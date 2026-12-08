// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: THE deadline walk (TASK-0363 P6): every blocked task whose receive, send, waitset or
//! fence deadline has passed is taken out of its wait and woken. It runs from a scheduling
//! syscall, the timer interrupt and an idle hart alike; before, there were three copies, two of
//! which knew only IPC, and the idle hart walked every task on every turn. Each hart's own floor
//! is recomputed with it (TASK-0363 P8).
//!
//! TASK-0330 P4: without the kernel lock and without the task table.
//! - Gated: skipped while the clock is before the earliest pending deadline.
//! - Serial by its own sequence. A hart that finds a walk running walks nothing: that walk
//!   began after the hart's stable read of the gate and reads its clock after it began, so it
//!   expires what was due to the hart.
//! - It finds the waiters through the timed waiters' index over the scheduling records
//!   (`sched::record`), and wakes them through their records.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the walk's protocol with the index, the skip and the orders that would lose a
//!   waiter in `sync::noted_bound`; the verdict in `deadline_rule` (host). `SELFTEST: wait
//!   deadline ok`, `KINIT: sweep` (QEMU, board)
//! INVARIANTS:
//! - The hart's interrupts are masked for the whole call. A timer interrupt here would wait in
//!   `stable()` for this very walk.
//! - No ranked lock is held at the gate or across a step: one thread lock per look.
//! - The clock is read after the walk began, the index after the bounds were cleared.
//! - A bit is cleared only in a hold that finds no timed wait.
//! - The wakes run after the walk ended. A wake can read `stable()` (a reservation holder's
//!   tick arm, `sched::reserve::runs`), which inside the walk would wait for itself.
//! - Wakes go through the records: no task table, no kernel lock.
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use crate::arch::riscv::read_time;
use crate::deadline_rule::{deadline_verdict, DeadlineVerdict};
use crate::ipc;
use crate::sched::record::{self, TimedWait};
use crate::sched::Scheduler;
use crate::task::{self, BlockReason, Pid};
use crate::trap::own_deadlines as own;

use super::{observe_wake_outcome, sync_objects};

/// The expired waiters one walk wakes; past them an expired waiter is noted at its deadline, so
/// the gate stays due and the next walk wakes it. One index word's worth, on the stack.
const WAKES_PER_WALK: usize = 64;

/// The walk. Returns how many tasks it woke. Any hart, holding no ranked lock.
pub(crate) fn expire_deadlines(
    router: &ipc::Router,
    waitsets: &crate::waitset::WaitsetTable,
    fences: &crate::fence::FenceTable,
) -> usize {
    let _irq = crate::sync::spin_irq::IrqOffGuard::new();
    // The clock, then the gate through `stable()` (it waits out a walk in flight), then the
    // begin: a walk that a failed begin meets began after this gate read.
    if crate::cpu_main::idle::now_ns() < own::blocked_gate() {
        crate::trap::budgets::record_sweep_skipped();
        return 0;
    }
    let Some(walk) = own::try_begin(own::Kind::Blocked) else {
        crate::trap::budgets::record_sweep_busy();
        return 0;
    };
    let sweep_t0 = read_time();
    // The walk's clock, after it began: never behind a hart that skipped for it.
    let now = crate::cpu_main::idle::now_ns();
    let mut expired = [Pid::KERNEL; WAKES_PER_WALK];
    let (mut kept, mut looked) = (0usize, 0usize);
    // The index after the clears: a waiter that lowered before them set its bit before.
    for (base, word) in record::timed_words() {
        let mut bits = word;
        while bits != 0 {
            let pid = Pid::from_raw(base.as_raw() + bits.trailing_zeros());
            bits &= bits - 1;
            let Some(wait) = look(pid) else { continue };
            looked += 1;
            // The decision is `deadline_rule` (host-tested); the walk only acts on it. Every
            // deadline still pending is noted: the earliest is the gate after this walk, and its
            // hart's own floor — exact, with what blocks beside the walk kept
            // (`sync::noted_bound`).
            match deadline_verdict(Some(wait.deadline_ns), now, wait.blocked) {
                DeadlineVerdict::Pending(d) => walk.note(wait.blocked_on.as_index(), d),
                DeadlineVerdict::Expired => match expired.get_mut(kept) {
                    Some(slot) => {
                        *slot = pid;
                        kept += 1;
                    }
                    None => walk.note(wait.blocked_on.as_index(), wait.deadline_ns),
                },
                DeadlineVerdict::Untimed => {}
            }
        }
    }
    walk.publish();
    // Wake-half attribution (see `budgets::SWEEP_MAX_WAKES`): counted only on tasks that
    // expired, so a quiet sweep pays nothing for it.
    let (mut wakes, mut wake_ticks) = (0usize, 0u64);
    for &pid in &expired[..kept] {
        let t0 = read_time();
        if wake_expired(pid, now, router, waitsets, fences) {
            wakes += 1;
            wake_ticks += read_time().saturating_sub(t0);
        }
    }
    crate::trap::budgets::record_sweep(
        read_time().saturating_sub(sweep_t0),
        looked,
        wakes,
        wake_ticks,
    );
    wakes
}

/// One hold of `pid`'s thread lock: the timed wait it is in, if any; with none, its bit is
/// cleared in that hold. `None` too for a pid without a record (none is ever set).
fn look(pid: Pid) -> Option<TimedWait> {
    let thread = record::get(pid)?.thread();
    let wait = thread.timed_wait();
    if wait.is_none() {
        record::clear_timed(pid, &thread);
    }
    wait
}

/// Takes `pid` out of the wait the walk found expired at `now`, and wakes it (it returns
/// `TimedOut` on re-entry). Looked at again first: the walk's look and this are two holds, and
/// in between the thread may have been woken, or have begun a newer wait — which lowered the
/// bounds after the walk's clear and is kept in them. Whether it woke it.
fn wake_expired(
    pid: Pid,
    now: u64,
    router: &ipc::Router,
    waitsets: &crate::waitset::WaitsetTable,
    fences: &crate::fence::FenceTable,
) -> bool {
    let Some(wait) = record::get(pid).and_then(|rec| rec.thread().timed_wait()) else {
        return false;
    };
    if deadline_verdict(Some(wait.deadline_ns), now, wait.blocked) != DeadlineVerdict::Expired {
        return false;
    }
    note_late(pid, now, &wait);
    match wait.reason {
        BlockReason::IpcRecv { endpoint, .. } => {
            let _ = router.remove_recv_waiter(endpoint, pid.as_raw());
        }
        BlockReason::IpcSend { endpoint, .. } => {
            let _ = router.remove_send_waiter(endpoint, pid.as_raw());
        }
        BlockReason::Waitset { ws_id, .. } => {
            // Every member lists it (a receiver's and a sender's): the members are copied out,
            // the endpoints visited without the waitset's lock.
            let mut buf = [0u32; crate::waitset::MAX_WAITSET_MEMBERS];
            let n = waitsets.members(crate::waitset::WaitsetId(ws_id), &mut buf).unwrap_or(0);
            sync_objects::deregister_members(router, &buf[..n], pid.as_raw());
        }
        BlockReason::Fence { fence_id, .. } => {
            fences.remove_waiter(crate::fence::FenceId(fence_id), pid.as_raw());
        }
        BlockReason::Futex { .. } => {
            let _ = record::leave_word(pid);
        }
        _ => {}
    }
    crate::sched::ready::deadline_wakes(pid);
    observe_wake_outcome(task::wake::wake(pid, &mut Scheduler::unlocked()));
    true
}

/// A deadline delivered late names itself (the first few of a boot): how late, by which hart,
/// for a task that blocked on which — the hart whose timer was armed for it.
fn note_late(pid: Pid, now: u64, wait: &TimedWait) {
    const LATE_NS: u64 = 2_000_000;
    const NAMED: usize = 8;
    static LATE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let late = now.saturating_sub(wait.deadline_ns);
    if late >= LATE_NS && LATE.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < NAMED {
        log_info!(
            target: "smp",
            "KINIT: deadline late (pid={} late_us={} by=cpu{} blocked_on=cpu{})",
            pid.as_raw(),
            late / 1_000,
            crate::smp::cpu_current_id().as_index(),
            wait.blocked_on.as_index()
        );
    }
}
