// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The exit storm (TASK-0330 P10): two hundred processes of three tasks each — a
//! leader and two threads it starts, one yielding for ever, one exiting by itself — die in
//! waves, half by their leader's own exit under its running threads, half by execd's kill.
//! An exit, a kill and a reap take no kernel lock, so they meet on every hart at once; what
//! the storm proves is that nothing is left: every address space freed, every task released.
//! The kernel's memory record counts both (`mm_stats`' `spaces` and `tasks`), read before the
//! first spawn and after the last reap. Run on the selftest's order (`IMG_STORM`): every launch
//! is execd's own, so no other process is born while execd is here — but the record counts the
//! whole system, and a process that lives already may start threads: an app the user opened a
//! moment before made its eight workers during the storm (board, 2026-12-25). A storm whose
//! COUNTS do not come out is therefore run again, at most `STORMS` times, and says so; one that
//! leaves something behind leaves it every time. Where nobody opens an app the line itself is
//! the failure (`scripts/qemu-test.sh`).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU and board (`SELFTEST: exit storm ok (procs=200 threads=600
//!   spaces_left=0 zombies_left=0)`; the FAIL line names what is missing)
//! INVARIANTS: every wait here is for one named child, or ends at a deadline — a child that is
//!   not the storm's is never reaped here (the reaper of record does that)

use demo_exit0::{DEMO_STORM_EXIT_ELF, DEMO_STORM_SPIN_ELF};
use nexus_abi::{DebugLine, ExitReason, Pid};

use super::emit::emit_line;

/// Processes of a wave: all alive at once, then all dying at once.
const WAVE: usize = 25;
/// Waves: even ones are killed, odd ones exit by themselves.
const WAVES: usize = 8;
/// Tasks of a storm process: its leader and the two threads it starts.
const TASKS_EACH: u64 = 3;
/// How long a wave's threads may take to be born, and the counts to come back after the last
/// reap (a thread killed while it ran dies at its hart's next trap).
const SETTLE_NS: u64 = 2_000_000_000;

/// Storms at most, when the counts say something else moved.
const STORMS: usize = 3;

/// What one storm counted.
#[derive(Default)]
struct Tally {
    procs: u64,
    threads: u64,
    spaces_left: u64,
    zombies_left: u64,
    /// The first step that failed, if any.
    failed: Option<Failed>,
}

#[derive(Clone, Copy)]
struct Failed {
    why: &'static str,
    /// Judged by the system's counts, which somebody else can move.
    counted: bool,
}

impl Tally {
    fn fail(&mut self, why: &'static str) {
        self.failed.get_or_insert(Failed { why, counted: false });
    }

    fn miscount(&mut self, why: &'static str) {
        self.failed.get_or_insert(Failed { why, counted: true });
    }
}

/// The address spaces alive and the tasks not yet released, as the kernel counts them.
fn counts() -> Option<(u64, u64)> {
    nexus_abi::mm_stats().ok().map(|mm| (mm.spaces, mm.tasks))
}

/// Yields until `done` holds or `SETTLE_NS` passed; `true` when it held.
fn settled(mut done: impl FnMut() -> bool) -> bool {
    let start = nexus_abi::nsec().unwrap_or(0);
    loop {
        if done() {
            return true;
        }
        if nexus_abi::nsec().unwrap_or(u64::MAX).saturating_sub(start) > SETTLE_NS {
            return false;
        }
        let _ = nexus_abi::yield_();
    }
}

/// One wave of `image`'s processes: started together, then — `kill` — killed once every thread
/// of the wave is born, or left to exit under their own threads; each reaped by name.
fn wave(image: u32, kill: bool, tally: &mut Tally) {
    let Some((_, tasks_before)) = counts() else {
        return tally.fail("stats");
    };
    let mut pids = [0 as Pid; WAVE];
    let mut started = 0usize;
    for pid in pids.iter_mut() {
        // One stack page: the leader pushes nothing, its threads use registers only. Killable
        // and limited like every child of execd (ADR-0118).
        let Ok(child) = nexus_abi::exec_vmo(image, 1, 0, "", super::limit::app_birth(None)) else {
            tally.fail("spawn");
            break;
        };
        *pid = child;
        started += 1;
        if nexus_abi::task_resume(child).is_err() {
            tally.fail("resume");
        }
    }
    let pids = &pids[..started];
    tally.procs += started as u64;
    if kill {
        // Every leader and both its threads exist (the thread that exited is unreaped: its
        // leader never waits) — only then is the kill one of a whole process.
        let all = tasks_before + started as u64 * TASKS_EACH;
        if settled(|| counts().is_some_and(|(_, tasks)| tasks >= all)) {
            tally.threads += started as u64 * TASKS_EACH;
        } else {
            tally.miscount("threads not born");
        }
        for pid in pids {
            if nexus_abi::task_kill(*pid).is_err() {
                tally.fail("kill");
            }
        }
    }
    for pid in pids {
        match nexus_abi::wait_with_reason(*pid as i32) {
            Ok((_, _, ExitReason::Killed)) if kill => {}
            // A clean exit is the leader's own, after both threads were started (a failed
            // start exits non-zero).
            Ok((_, 0, ExitReason::Clean)) if !kill => tally.threads += TASKS_EACH,
            Ok(_) => tally.fail("exit reason"),
            Err(_) => tally.fail("wait"),
        }
    }
}

/// One storm: every wave, then the counts back where they began.
fn storm(exits: u32, spins: u32) -> Tally {
    let mut tally = Tally::default();
    let Some((spaces_before, tasks_before)) = counts() else {
        tally.fail("stats");
        return tally;
    };
    let start = nexus_abi::nsec().unwrap_or(0);
    for n in 0..WAVES {
        let kill = n % 2 == 0;
        wave(if kill { spins } else { exits }, kill, &mut tally);
    }
    let reaped = nexus_abi::nsec().unwrap_or(start);
    // A killed thread that was running dies at its hart's next trap, after its leader's reap:
    // the counts come back within a tick or two. A process that dies elsewhere only lowers them.
    let back = settled(|| {
        counts().is_some_and(|(spaces, tasks)| spaces <= spaces_before && tasks <= tasks_before)
    });
    let end = nexus_abi::nsec().unwrap_or(reaped);
    let (spaces, tasks) = counts().unwrap_or((u64::MAX, u64::MAX));
    tally.spaces_left = spaces.saturating_sub(spaces_before);
    tally.zombies_left = tasks.saturating_sub(tasks_before);
    if !back {
        tally.miscount("left behind");
    }
    DebugLine::new()
        .put(b"execd: exit storm (waves=")
        .u64(WAVES as u64)
        .put(b" us=")
        .u64(reaped.saturating_sub(start) / 1000)
        .put(b" settle_us=")
        .u64(end.saturating_sub(reaped) / 1000)
        .put(b")")
        .emit();
    tally
}

/// Runs the storm and prints its verdict; `true` when nothing was left.
pub(super) fn run() -> bool {
    let (Ok(exits), Ok(spins)) = (
        nexus_abi::sealed_image(DEMO_STORM_EXIT_ELF),
        nexus_abi::sealed_image(DEMO_STORM_SPIN_ELF),
    ) else {
        emit_line("SELFTEST: exit storm FAIL (image seal)");
        return false;
    };
    let mut tally = storm(exits, spins);
    for _ in 1..STORMS {
        let Some(Failed { why, counted: true }) = tally.failed else {
            break;
        };
        DebugLine::new()
            .put(b"execd: exit storm again (why=")
            .put(why.as_bytes())
            .put(b" spaces=")
            .u64(tally.spaces_left)
            .put(b" tasks=")
            .u64(tally.zombies_left)
            .put(b")")
            .emit();
        tally = storm(exits, spins);
    }
    let (_, _) = (nexus_abi::cap_close(exits), nexus_abi::cap_close(spins));
    let line = DebugLine::new()
        .put(if tally.failed.is_none() {
            b"SELFTEST: exit storm ok (procs="
        } else {
            b"SELFTEST: exit storm FAIL (procs="
        })
        .u64(tally.procs)
        .put(b" threads=")
        .u64(tally.threads)
        .put(b" spaces_left=")
        .u64(tally.spaces_left)
        .put(b" zombies_left=")
        .u64(tally.zombies_left);
    match tally.failed {
        None => line.put(b")").emit(),
        Some(Failed { why, .. }) => line.put(b" why=").put(why.as_bytes()).put(b")").emit(),
    }
    tally.failed.is_none()
}
