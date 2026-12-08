// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: killing a task that is NOT the current one (TASK-0333 6d, ADR-0082, RFC-0111): the
//! parent's `task_kill` of a child, a process leader's exit taking its threads, the kernel's
//! own kills (a page that cannot come back). The authority, the look at where the task is and
//! the claim of its exit are ONE hold of the target's process lock (TASK-0330 P10): a task no
//! hart runs is marked parked (no wake starts it again), claimed in that hold and sent through
//! the one exit funnel here — a thaw or a start reads it not `Live` from then on. A task
//! running on another hart gets `Pending::Kill` and a resched IPI, and that hart runs the
//! funnel where it next passes the order: its trap entry, its sleep, its dispatch.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rule in `task::life` (host: a kill against an exit, a spawn, a thaw);
//!   `KSELFTEST: process exit takes threads ok`; execd's kill probe (`SELFTEST: task kill
//!   ok`); `tests_process.rs` (the refusals)
//! INVARIANTS: one funnel per task; nothing but the target's thread lock and a run queue's is
//!   taken under its process lock; the order and its wake are left outside that hold

use super::*;
use crate::task::exit::Claimed;
use crate::task::{ExitReason, Pending, Pid, TaskTable};

/// Where a kill order went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillOutcome {
    /// The funnel ran here: the task is a zombie (or released, for an orphan).
    Done,
    /// The task runs on another hart; it exits where it next passes the order.
    Deferred,
    /// Nothing to do: already dying or dead, no such task, or not the caller's child.
    Gone,
    /// The caller's child, but one its parent may not kill.
    Denied,
}

/// By what right a task is killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// `task_kill`: the caller is its parent, and it is `killable`.
    Parent(Pid),
    /// A leader's exit takes its threads: the task is still a thread of that leader in the
    /// hold that kills it — the list is a copy, read before that hold (`task::process::member`).
    Leader(Pid),
    /// The kernel's own: a page cannot come back.
    Kernel,
    /// A thread ends its own process (ADR-0105): the target is the leader of the process the
    /// caller is a thread of. A leader on another hart finds the exit it is to publish in its
    /// estate (`Estate::ended`), written in the hold that left it the order.
    Thread,
}

/// What the one hold found.
enum Look {
    Gone,
    Denied,
    Running(crate::types::CpuId),
    /// Parked, and its exit claimed in that hold.
    Parked,
}

/// Kills `target`, which must not be the current task.
#[allow(clippy::too_many_arguments)]
pub(crate) fn kill_task(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    target: Pid,
    by: By,
    status: i32,
    reason: ExitReason,
) -> KillOutcome {
    let Some(task) = tasks.task(target) else { return KillOutcome::Gone };
    if target == tasks.current_pid() {
        return KillOutcome::Gone;
    }
    let mut claimed: Option<Claimed> = None;
    let look = {
        let mut held = task.process();
        let refused = match by {
            By::Parent(me) if held.life.authority(me.as_raw()).is_err() => Some(Look::Gone),
            By::Parent(_) if !held.life.estate.killable => Some(Look::Denied),
            By::Leader(leader) if held.life.leader() != Some(leader.as_raw()) => Some(Look::Gone),
            _ if !held.life.is_live() => Some(Look::Gone),
            _ => None,
        };
        // Parked — off its queue, and no wake starts it again — and claimed here; or left to
        // the hart that runs it (`TaskTable::park`).
        let look = refused.unwrap_or_else(|| match TaskTable::park(target, scheduler) {
            Some(cpu) => Look::Running(cpu),
            None => {
                claimed = Claimed::take(&mut held);
                Look::Parked
            }
        });
        if matches!((&look, by), (Look::Running(_), By::Thread)) {
            held.life.estate.ended = Some((status, reason));
        }
        look
    };
    match (look, claimed) {
        (Look::Denied, _) => KillOutcome::Denied,
        (Look::Running(cpu), _) => {
            tasks.mark_pending(target, Pending::Kill, scheduler);
            let _ = crate::smp::request_resched(cpu);
            KillOutcome::Deferred
        }
        (Look::Parked, Some(claimed)) => {
            // Not running anywhere: off every queue, then the funnel.
            scheduler.purge(target);
            let dying = super::task_image::Dying { pid: target, status, reason };
            super::task_image::funnel(tasks, router, scheduler, tables, dying, claimed);
            KillOutcome::Done
        }
        (Look::Gone | Look::Parked, _) => KillOutcome::Gone,
    }
}

/// The current task ends its PROCESS with `(status, reason)` (ADR-0105, RFC-0124 §4): `exit`
/// from any thread, a fault of any thread — a process that lost a thread to a fault would run
/// on with a lock that thread held and a job nobody finishes. From the leader this is its own
/// exit, which takes the threads. From a thread: the leader is killed with that exit — here
/// if no hart runs it, by its own hart otherwise — and takes the other threads; then the
/// caller's own exit, which nobody waits for.
pub fn exit_process_and_release(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    status: i32,
    reason: ExitReason,
) {
    let process = tasks.current_process();
    if process != tasks.current_pid() {
        let _ = kill_task(tasks, router, scheduler, tables, process, By::Thread, status, reason);
    }
    super::exit_current_and_release(tasks, router, scheduler, tables, status, reason);
}

/// The exit a kill order ends the current task with: the one a thread of its process left it
/// (`By::Thread`), else a kill's own.
pub(crate) fn ordered_exit(tasks: &TaskTable) -> (i32, ExitReason) {
    let left = tasks.current_task().process().life.estate.ended.take();
    left.unwrap_or((-9, ExitReason::Killed))
}

/// `leader` died: every thread of its process (`members`, the list its exit's claim took) is
/// killed. Returns how many were taken (parked ones here, running ones by their hart).
pub(crate) fn kill_members(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    leader: Pid,
    members: &[u32],
) -> usize {
    let mut taken = 0usize;
    for &member in members {
        match kill_task(
            tasks,
            router,
            scheduler,
            tables,
            Pid::from_raw(member),
            By::Leader(leader),
            -9,
            ExitReason::Killed,
        ) {
            KillOutcome::Done | KillOutcome::Deferred => taken += 1,
            KillOutcome::Gone | KillOutcome::Denied => {}
        }
    }
    taken
}
