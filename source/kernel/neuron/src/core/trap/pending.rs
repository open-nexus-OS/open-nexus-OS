// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a trap entry does to the hart's CURRENT task before anything else runs on
//! its behalf: the orders (TASK-0333 6d, ADR-0082). Another hart leaves a `Pending::Kill` or a
//! `Pending::Freeze` while this task runs here, and rings a resched IPI. The order is checked at
//! the entries a user task has into the kernel: the syscall (`ipc_entry::serve`), the page fault
//! (`fault_entry::serve`) and the interrupts (timer tick, IPI: [`run_order`]). This is how a
//! signal is delivered on the return to user mode. A frozen task's trap re-executes on the thaw
//! (its `sepc` is not advanced). An order runs on the task's own record and the objects' own
//! locks (TASK-0330 P10): a kill is the exit funnel, a freeze one hold of the thread's lock.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU SMP lanes (`KSELFTEST: task freeze ok`, `KSELFTEST: process exit takes
//!   threads ok` with a running worker thread)

use super::*;
use crate::sched::record::Record;
use crate::task::Pending;

/// An interrupt entry's check from user mode (TASK-0330 P4): the order left for the
/// interrupted task `task` (`leave::interrupted`), if any. `true`: the task left this hart and
/// `frame` is staged, so the trap returns at once.
pub(super) fn run_order(frame: &mut TrapFrame, task: Option<&Record>) -> bool {
    let Some(rec) = task.filter(|rec| rec.pending().is_some()) else {
        return false;
    };
    *rec.frame_mut() = *frame;
    let gone = run_free(rec);
    if gone {
        super::leave::leave(frame);
    }
    gone
}

/// Runs the order left for this hart's current task — its whole state in its record `rec`
/// (TASK-0330 P10): a kill is the exit funnel, each object under its own lock; a freeze is one
/// hold of the thread's lock under its leader's. `true`: the task is off this hart, the hart on
/// the kernel's own space and running no task — the caller sends it into its scheduler loop.
/// `false`: no order, or a freeze thawed since: the task runs on.
///
/// Nothing of the task is touched after a kill's funnel: once its exit is published, its
/// parent — on any hart — reaps it, and the record is no task's any more.
pub(crate) fn run_free(rec: &Record) -> bool {
    let Some((router, tables)) = super::ipc_entry::exit_objects() else {
        return false;
    };
    let Some(order) = rec.orders().take() else {
        return false;
    };
    let mut tasks = task::TaskTable::facade();
    let mut scheduler = Scheduler::unlocked();
    match order {
        Pending::Kill => {
            // A thread of this process that ended it left the exit to publish (ADR-0105).
            let (status, reason) = crate::syscall::api::ordered_exit(&tasks);
            crate::syscall::api::exit_current_and_release(
                &mut tasks,
                router,
                &mut scheduler,
                tables,
                status,
                reason,
            )
        }
        // Thawed since the order was left: the task runs on.
        Pending::Freeze => {
            if !tasks.freeze_current(&mut scheduler, crate::sched::class::off_space) {
                return false;
            }
        }
    }
    task::set_current_here(crate::types::Pid::KERNEL);
    true
}
