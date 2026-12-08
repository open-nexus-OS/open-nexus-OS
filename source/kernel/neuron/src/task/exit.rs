// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a task's exit in its record (TASK-0330 P10): the claim and what it takes out, the
//! thread's state after it, and the publish. The funnel around them — endpoints, waiters, the
//! image, the threads, the children, the parent — is `syscall::api::task_image`. The claim's
//! hold takes the capability table, the endpoint bound for children's deaths and the image's
//! blocks; each is dropped or freed outside it.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rule in `task::life` (host, every interleaving of an exit with a kill, a
//!   spawn, a wait, a freeze and a gift); `KSELFTEST: task exit releases ok`,
//!   `KSELFTEST: process exit takes threads ok`
//! INVARIANTS: one exit per task (`Life::claim_exit`), claimed before anything of the task is
//!   torn down; a thread is published under its leader's lock and then its own (ascending pid);
//!   an exit is published only after no hart runs on the task's space on its behalf; nothing is
//!   dropped, logged or called under a process lock

use alloc::vec::Vec;
use core::mem::{replace, take};

use super::life::{Claim, Published};
use super::{BlockReason, ExitReason, ImageAllocs, Pid, TaskTable};
use crate::cap::{CapTable, PinnedEndpoint};
use crate::sched::record::{self, Life, Process};
use crate::trap::TrapFrame;

/// What a claim's hold took out of a task, for the one funnel that owns its exit from here on.
#[must_use = "a claimed task is torn down by its funnel, or it stays `Exiting` for good"]
pub struct Claimed {
    /// Whom the exit is told to, the leader a thread is published under, the threads and the
    /// children it leaves behind.
    pub claim: Claim,
    /// Its capability table: what it named is judged and dropped by the funnel.
    pub caps: CapTable,
    /// The endpoint it bound for its children's deaths: a dead task hears of none.
    pub notify: Option<PinnedEndpoint>,
    /// The pool blocks of its image: the funnel's to give back.
    pub image: ImageAllocs,
}

impl Claimed {
    /// The claim (`Live -> Exiting`) and what the task was given, in the caller's hold of its
    /// process lock. `None`: not `Live` — another funnel has it, or it never lived.
    pub fn take(held: &mut Process) -> Option<Self> {
        let claim = held.life.claim_exit()?;
        let caps = replace(&mut held.caps, CapTable::empty());
        let estate = &mut held.life.estate;
        estate.bootstrap_slot = None;
        Some(Self {
            claim,
            caps,
            notify: estate.exit_notify.take(),
            image: estate.image_allocs.take(),
        })
    }
}

impl TaskTable {
    /// Claims `pid`'s exit for the caller's funnel: the current task on a voluntary exit, an
    /// order's execution or a fault. A kill of another task claims in its own look
    /// (`syscall::api::process_kill`).
    pub fn claim_exit(&self, pid: Pid) -> Option<Claimed> {
        Claimed::take(&mut self.task(pid)?.process())
    }

    /// A claimed task's thread state: it waits for nothing, is nobody's to start, and an order
    /// left for it is void. A fence it waited on forgets it (its IPC and waitset waits go with
    /// the funnel's `remove_waiter_from_all`).
    pub fn settle_exit(&self, pid: Pid, fences: &crate::fence::FenceTable) {
        let Some(rec) = self.task(pid) else { return };
        let reason = {
            let mut thread = rec.thread();
            let reason = thread.reason;
            thread.frozen = false;
            thread.suspended = false;
            thread.unstarted = false;
            // A call it had committed holds its reply endpoint no longer.
            thread.call = None;
            thread.end_wait();
            reason
        };
        let _ = rec.orders().take();
        // A fence's lock ranks below the thread's (RFC-0102): left outside that hold.
        match reason {
            Some(BlockReason::Fence { fence_id, .. }) => {
                fences.remove_waiter(crate::fence::FenceId(fence_id), pid.as_raw());
            }
            // A word's bucket is an IPC lock too: the waiter leaves it here, in its exit.
            Some(BlockReason::Futex { .. }) => {
                let _ = crate::sched::record::leave_word(pid);
            }
            _ => {}
        }
        // TASK-0333 6f-3: a half console line the task left is ended at its death.
        crate::hal::console_line::task_exited(pid.as_raw());
        // The record is the funnel's: the task's own hart's, or a parked task's claimer's.
        *rec.frame_mut() = TrapFrame::default();
        *rec.fp_mut() = crate::trap::fp::Held::NONE;
    }

    /// Publishes a claimed task's exit, after no hart runs on its space on its behalf: a zombie
    /// its parent reads (`false`), or — a thread whose leader is gone, a child whose parent
    /// died first — released, which the caller does (`true`). The zombie keeps its space and
    /// the ids of the objects its table named (`orphans`, RFC-0100 §1) for its reap.
    pub fn publish_exit(
        &self,
        pid: Pid,
        leader: Option<u32>,
        mut orphans: Vec<u32>,
        status: i32,
        reason: ExitReason,
    ) -> bool {
        let Some(rec) = self.task(pid) else { return false };
        let published = {
            let leader = leader.and_then(|leader| record::get(Pid::from_raw(leader)));
            let mut leader = leader.map(|leader| leader.process());
            let mut held = rec.process();
            held.life.estate.orphan_vmos = take(&mut orphans);
            let leader = leader.as_deref_mut().map(|leader| &mut leader.life);
            Life::publish(&mut held.life, pid.as_raw(), leader, status, reason)
        };
        if let Err(refused) = published {
            log_error!(
                target: "task",
                "TASK: exit not published pid={} ({:?})",
                pid.as_raw(),
                refused
            );
        }
        published == Ok(Published::Released)
    }
}
