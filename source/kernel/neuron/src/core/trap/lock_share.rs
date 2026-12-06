// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a hart is in the kernel for — a syscall number, or a trap kind that is no
//! syscall — as one id: what a ranked lock's holder word and a long hold's line name
//! (`sync::ranked`, `sync::lock_budget`: `by=`). And the idle delivery's time by its parts,
//! per measurement window. Until TASK-0330 P10 this module summed the kernel lock's time per
//! holder; the lock is gone and its sums with it, the ids keep their numbers so logs compare.
//! Pure atomics and arithmetic, NOT target-gated, so the window rule runs on the host.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests::a_trap_is_named_by_its_cause_and_a_syscall_by_its_number`,
//!   `tests::a_delivery_counts_for_the_window_it_began_in`)
//! INVARIANTS: a sample belongs to the window it BEGAN in (the rule of `sched::ready_stats`);
//!   an id outside the syscall numbers is a trap kind or `OTHER`, never dropped.
//! ADR: docs/adr/0049-bkl-lockclass-and-softrt-cpu-placement.md

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Syscall numbers are their own id below this.
pub const SYSCALLS: usize = 80;
/// The timer interrupt's delivery and preemption.
pub const TIMER: usize = SYSCALLS;
/// A resched IPI's preemption.
pub const IPI: usize = SYSCALLS + 1;
/// An external interrupt's delivery to its endpoint.
pub const EXTERNAL: usize = SYSCALLS + 2;
/// A page fault (commit on touch, swap-in, the fault's verdict).
pub const FAULT: usize = SYSCALLS + 3;
/// A hart's scheduling loop: its pick, its deliveries, its watch.
pub const IDLE: usize = SYSCALLS + 4;
/// Every other trap (an illegal instruction, a cache right).
pub const OTHER: usize = SYSCALLS + 5;
// `SYSCALLS + 6` and `SYSCALLS + 7` are retired: the idle loops' holds of the kernel lock.

/// What a trap with cause `scause` and syscall register `a7` is in the kernel for.
pub const fn trap_id(scause: usize, a7: usize) -> usize {
    const INTERRUPT: usize = 1 << (usize::BITS - 1);
    if scause & INTERRUPT != 0 {
        return match scause & !INTERRUPT {
            1 => IPI,
            5 => TIMER,
            9 => EXTERNAL,
            _ => OTHER,
        };
    }
    match scause {
        8 if a7 < SYSCALLS => a7,
        12 | 13 | 15 => FAULT,
        _ => OTHER,
    }
}

static WINDOW_START_TICKS: AtomicU64 = AtomicU64::new(0);

/// The parts of a hart's idle delivery (`trap::deliver_idle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliverPart {
    /// The timer caps that fired (`process_expired_timers`).
    Caps = 0,
    /// The one deadline walk (receive, send, waitset, fence; `syscall::api::expire_deadlines`).
    DeadlineWalk = 1,
    /// The device lines: this hart's stash and its claims (`irq::dispatch_external`).
    Lines = 2,
}

static DELIVER_TICKS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The idle deliveries in this window, and those that delivered nothing.
static DELIVERIES: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// One idle delivery ran; `dry`: it woke no task, fired no cap and handed no line on.
#[inline]
pub fn record_delivery(dry: bool) {
    DELIVERIES[0].fetch_add(1, Ordering::Relaxed);
    if dry {
        DELIVERIES[1].fetch_add(1, Ordering::Relaxed);
    }
}

/// `(deliveries, dry)` in this window.
pub fn deliveries() -> (usize, usize) {
    (DELIVERIES[0].load(Ordering::Relaxed), DELIVERIES[1].load(Ordering::Relaxed))
}

/// `ticks` of the idle delivery went to `part` (in the window it began in).
#[inline]
pub fn record_deliver(part: DeliverPart, t0: u64, ticks: u64) {
    if t0 >= WINDOW_START_TICKS.load(Ordering::Relaxed) {
        DELIVER_TICKS[part as usize].fetch_add(ticks, Ordering::Relaxed);
    }
}

/// Begins a new window at tick `now`.
pub fn reset(now: u64) {
    WINDOW_START_TICKS.store(now, Ordering::Relaxed);
    DELIVER_TICKS.iter().for_each(|ticks| ticks.store(0, Ordering::Relaxed));
    DELIVERIES.iter().for_each(|n| n.store(0, Ordering::Relaxed));
}

/// Microseconds of the idle delivery's `part` in this window.
pub fn deliver_us(part: DeliverPart, ticks_per_us: u64) -> u64 {
    DELIVER_TICKS[part as usize].load(Ordering::Relaxed) / ticks_per_us.max(1)
}

/// The window's start tick (the report's lines carry the window's length).
pub fn window_start() -> u64 {
    WINDOW_START_TICKS.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trap_is_named_by_its_cause_and_a_syscall_by_its_number() {
        let interrupt = 1usize << (usize::BITS - 1);
        assert_eq!(trap_id(8, 58), 58);
        assert_eq!(trap_id(8, SYSCALLS), OTHER, "no number reaches into the trap kinds");
        assert_eq!(trap_id(13, 58), FAULT, "a fault's a7 is no syscall");
        assert_eq!(trap_id(interrupt | 5, 58), TIMER);
        assert_eq!(trap_id(interrupt | 1, 0), IPI);
        assert_eq!(trap_id(interrupt | 9, 0), EXTERNAL);
        assert_eq!(trap_id(2, 0), OTHER);
        assert_eq!(IDLE, 84, "the ids keep their numbers: logs compare across boots");
    }

    // One test for the statics: they are process-wide. A tick is a microsecond here.
    #[test]
    fn a_delivery_counts_for_the_window_it_began_in() {
        reset(1_000);
        record_deliver(DeliverPart::DeadlineWalk, 1_500, 20);
        record_deliver(DeliverPart::Caps, 900, 99); // began before the window
        record_deliver(DeliverPart::Lines, 1_700, 7);
        assert_eq!(deliver_us(DeliverPart::DeadlineWalk, 1), 20);
        assert_eq!(deliver_us(DeliverPart::Caps, 1), 0);
        assert_eq!(deliver_us(DeliverPart::Lines, 1), 7);
        // 24 ticks per microsecond (the board): times are divided, counts are not.
        assert_eq!(deliver_us(DeliverPart::DeadlineWalk, 24), 0);
        record_delivery(true);
        record_delivery(false);
        assert_eq!(deliveries(), (2, 1), "every delivery counted, the dry ones apart");

        reset(2_000);
        assert_eq!(deliver_us(DeliverPart::DeadlineWalk, 1), 0);
        assert_eq!(deliveries(), (0, 0));
        assert_eq!(window_start(), 2_000);
    }
}
