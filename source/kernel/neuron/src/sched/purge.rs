// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: taking a task out of the order for good — it blocks, it exits, it is killed or
//! frozen (TASK-0330 P11). The purge follows the record's owner word to the one hart that
//! holds the task and takes that hart's queue lock alone; the rule is `run_queue::owner`
//! (pure, host-tested), this file takes the locks. It used to walk every hart's lock inside
//! the caller's thread hold: 11 takes for a wake that needs none (its task's record is free).
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `sched/owner_tests.rs` (host: the looks, their bound, the stale word) + the
//!   QEMU lanes; debug and `lock_rank_check` builds check every directed purge against all
//!   queues
//! INVARIANTS: one queue lock at a time (rank 7, under the caller's thread lock, rank 6); the
//!   word is freed only in a hold of the queue lock of the hart it named, after the task left
//!   that hart's queues; a free word takes no lock

use super::*;
use crate::run_queue::owner::{purge_by_word, Purged};

impl Scheduler {
    /// Removes all queued references to `id` and clears it if currently running: on the hart
    /// its record's owner word names, under that hart's queue lock — no other is taken, and
    /// none for a record that is free (a blocked task's: a wake's). A word that moved at every
    /// look and an id without a record get the walk over every hart.
    pub fn purge(&mut self, id: TaskId) {
        let Some(record) = record::get(id) else { return Self::purge_walk(id) };
        let purged = purge_by_word(
            || record.owner(),
            |hart| {
                meter::metered(hart as usize, |q| {
                    // Read again in the hold: a word that still names this hart is a task on
                    // this hart or on none (`owner`'s rule) — out of its queues, then free.
                    let named = record.owner().is_some_and(|owner| owner.names(hart));
                    if named {
                        q.purge(id.as_raw());
                        record.set_owner(Owner::Free);
                    }
                    named
                }) == Some(true)
            },
        );
        match purged {
            Purged::Nothing => {}
            Purged::On(_) => Self::purge_check(id),
            Purged::Walk => Self::purge_walk(id),
        }
    }

    /// The purge of a task the selftests' queue helpers placed (`selftest_enqueue_on_cpu`,
    /// `selftest_schedule_on_cpu`, `selftest_reset_cpu` move tasks without their records'
    /// words): no word says where it is, so every hart is looked at.
    pub fn selftest_purge(&mut self, id: TaskId) {
        Self::purge_walk(id);
    }

    /// The degraded path: `id` off every hart, one queue lock after the other. Its record is
    /// freed in the hold of the hart its word names — never while another hart's queues, not
    /// looked at under their lock since, may hold it.
    fn purge_walk(id: TaskId) {
        let record = record::get(id);
        for cpu in 0..RUN_QUEUES.len() {
            let _ = meter::metered(cpu, |q| {
                q.purge(id.as_raw());
                if let Some(record) =
                    record.filter(|r| r.owner().is_some_and(|o| o.names(cpu as u16)))
                {
                    record.set_owner(Owner::Free);
                }
            });
        }
    }

    /// Debug and rank-check builds: after a purge the word directed, no hart's queues hold the
    /// task — or a writer of the word broke `owner`'s rule. Its callers purge the task they
    /// run or one nobody can queue (its thread's lock, a parked task), so none arrives between.
    #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
    fn purge_check(id: TaskId) {
        for cpu in 0..RUN_QUEUES.len() {
            if with(cpu, |q| q.holds(id.as_raw())) == Some(true) {
                panic!("sched: a task purged by its owner word is still on a run queue");
            }
        }
    }

    #[cfg(not(any(debug_assertions, feature = "lock_rank_check")))]
    fn purge_check(_id: TaskId) {}
}
