// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: per-task tallies of the measurement window, so a task's scheduling behaviour is
//! named instead of showing up as the scheduler's anonymous share of the harts. `YIELDS` counts
//! the `yield` syscalls (TASK-0363 P0: 70 000 yields a second on the board, their task unknown;
//! `KINIT: yield top`). `WAKES` counts the wakes that made a blocked task runnable (TASK-0375
//! P0, M2: idle wakeups per task — a service that sleeps until an event shows zero on an idle
//! system; `KINIT: wake top`, counted per baseline window). Pure atomics, NOT target-gated; the
//! yield syscall and the wake path feed it, the baseline report prints the three largest of each.
//!
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests::the_three_largest_tasks_are_named`)
//! INVARIANTS: a task beyond the table shares its last entry — counted, never dropped.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Tasks counted apart; a pid at or above this shares the last entry.
pub const TASKS: usize = 256;

/// One counter and the service id of its task's last event, per table entry.
pub struct TaskTally {
    counts: [AtomicU32; TASKS],
    service: [AtomicU64; TASKS],
}

/// The `yield` syscalls per task.
pub static YIELDS: TaskTally = TaskTally::new();
/// The wakes of a blocked task per task.
pub static WAKES: TaskTally = TaskTally::new();

/// One of the largest tasks of a tally: the task (its table entry), its service id, its count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counted {
    pub pid: u32,
    pub service_id: u64,
    pub count: u32,
}

impl TaskTally {
    const fn new() -> Self {
        Self {
            counts: [const { AtomicU32::new(0) }; TASKS],
            service: [const { AtomicU64::new(0) }; TASKS],
        }
    }

    /// Task `pid` of service `service_id` had one event.
    #[inline]
    pub fn record(&self, pid: u32, service_id: u64) {
        let entry = (pid as usize).min(TASKS - 1);
        self.counts[entry].fetch_add(1, Ordering::Relaxed);
        self.service[entry].store(service_id, Ordering::Relaxed);
    }

    /// Begins a new window.
    pub fn reset(&self) {
        for counter in &self.counts {
            counter.store(0, Ordering::Relaxed);
        }
    }

    /// The three tasks with the most events in the window, largest first, and the window's
    /// total.
    pub fn top(&self) -> ([Counted; 3], u64) {
        let mut top = [Counted::default(); 3];
        let mut total = 0u64;
        for (entry, counter) in self.counts.iter().enumerate() {
            let count = counter.load(Ordering::Relaxed);
            total += u64::from(count);
            let mut candidate = Counted {
                pid: entry as u32,
                service_id: self.service[entry].load(Ordering::Relaxed),
                count,
            };
            for slot in top.iter_mut() {
                if candidate.count > slot.count {
                    core::mem::swap(slot, &mut candidate);
                }
            }
        }
        (top, total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_largest_tasks_are_named() {
        let tally = TaskTally::new();
        assert_eq!(tally.top(), ([Counted::default(); 3], 0));
        for _ in 0..5 {
            tally.record(7, 0x77);
        }
        for _ in 0..9 {
            tally.record(40, 0x40);
        }
        tally.record(3, 0x3);
        tally.record(3, 0x3);
        tally.record(12, 0x12);
        // Two tasks beyond the table share its last entry.
        tally.record(TASKS as u32, 0xaa);
        tally.record(5_000, 0xbb);
        tally.record(5_000, 0xbb);
        let (top3, total) = tally.top();
        assert_eq!(total, 20);
        assert_eq!(
            top3,
            [
                Counted { pid: 40, service_id: 0x40, count: 9 },
                Counted { pid: 7, service_id: 0x77, count: 5 },
                Counted { pid: TASKS as u32 - 1, service_id: 0xbb, count: 3 },
            ]
        );
        tally.reset();
        assert_eq!(tally.top().1, 0);
    }
}
