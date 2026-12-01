// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a run-queue entry knows when it became runnable and what its hart ran then:
//! stamped where it enters a queue, read where it is dispatched, the difference recorded per
//! class in `ready_stats` (TASK-0330 P0 — the number TASK-0363's scheduler is judged by,
//! measured before it is built; TASK-0363 P0 — a late dispatch is attributed to what it
//! waited behind). A stolen task keeps its stamp: the wait it had on its victim's queue
//! counts, behind what the victim ran.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `ready_stats` (host); the board's `KINIT: ready latency` lines
//! ADR: docs/adr/0096-a-wake-preempts-a-task-of-a-higher-class-runs-at-the-trap-exit-the-soft-realtime-chain-is-interactive.md

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::*;

/// The clock a task's wait is stamped with where it enters a run queue (`run_queue` takes
/// it as a number).
#[inline]
pub(super) fn now_ticks() -> u64 {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        riscv::register::time::read() as u64
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        0
    }
}

/// The task leaves its queue for a hart: its wait is recorded for its class — or, dispatched
/// from its reservation's budget, for the reserved lane (TASK-0363 P3: the time right's gate).
#[inline]
pub(super) fn dispatched(task: &Task) {
    let reserved = task.res.is_some_and(|res| res.runs());
    let (now, per_us) = (now_ticks(), crate::hal::platform::ticks_per_us());
    crate::ready_stats::record(
        if reserved { crate::ready_stats::RESERVED } else { task.qos as usize },
        task.ready_at,
        now,
        per_us,
        task.behind,
    );
    if task.ready_at != 0 && now.saturating_sub(task.ready_at) >= RUN_LATE_US * per_us {
        run_late(task, now, per_us);
    }
}

/// A task a deadline woke that waits this long for a hart is named (the first few of a boot).
const RUN_LATE_US: u64 = 2_000;

/// Who the deadline walk woke last, by pid: the pid's low half above the tick's low 48 bits. A
/// later wake overwrites an earlier one of the same slot — a name lost, never a wrong one.
static DEADLINE_WOKEN: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
const TICK_MASK: u64 = (1 << 48) - 1;

/// The deadline walk is about to wake `pid`.
pub(crate) fn deadline_wakes(pid: Pid) {
    let raw = pid.as_raw();
    let word = (u64::from(raw & 0xffff) << 48) | (now_ticks() & TICK_MASK);
    DEADLINE_WOKEN[raw as usize % DEADLINE_WOKEN.len()].store(word, Ordering::Relaxed);
}

/// `KINIT: deadline run late`: the deadline was delivered in time and the woken task waited for
/// a hart — the half `KINIT: deadline late` does not see (TASK-0330 P10, 2026-11-30).
#[cold]
fn run_late(task: &Task, now: u64, per_us: u64) {
    const NAMED: usize = 8;
    static LATE: AtomicUsize = AtomicUsize::new(0);
    let word = DEADLINE_WOKEN[task.id as usize % DEADLINE_WOKEN.len()].load(Ordering::Relaxed);
    let woken = (task.ready_at & TICK_MASK).wrapping_sub(word & TICK_MASK);
    // Stamped just before this very wake's enqueue, or it was another wake.
    let this_wake = word >> 48 == u64::from(task.id & 0xffff) && woken <= 1_000 * per_us;
    if this_wake && LATE.fetch_add(1, Ordering::Relaxed) < NAMED {
        log_info!(
            target: "smp",
            "KINIT: deadline run late (pid={} ready_us={} behind={:?} cpu={})",
            task.id,
            now.saturating_sub(task.ready_at) / per_us.max(1),
            task.behind,
            crate::smp::cpu_current_id().as_index()
        );
    }
}
