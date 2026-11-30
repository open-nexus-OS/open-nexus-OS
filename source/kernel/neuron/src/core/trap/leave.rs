// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: how a trap that took no kernel lock gives its hart's task up (TASK-0330 P4,
//! ADR-0102, ADR-0100). The syscall's exit, a device interrupt's, the timer's and a resched
//! IPI's share one exit:
//! - the interrupted frame goes into the task's scheduling record first;
//! - one hold of the hart's run queue decides (the wake rule, a yield, or the tick's turn), and
//!   when the task is queued the hart leaves the task's address space in that same hold;
//! - the hart then returns into its scheduler loop, whose pick is the switch. The loop is the
//!   one dispatcher, so no trap activates a space. Or the task runs on with its registers
//!   untouched.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the queue operations on the host (`sched/run_queue_order_tests.rs`: the tick's
//!   turn against a requeue and a pick); QEMU lanes: no `KINIT: FAIL frame owner`,
//!   `KSELFTEST: fp state moved ok`, `KSELFTEST: vector state moved ok`, the rank-check lane
//! INVARIANTS: the frame is in the record before the hold that may queue the task; from that hold
//!   on the hart is on the kernel's own space (`mm::hart_spaces`) and touches neither the task's
//!   frame nor its record; a task that runs on resumes with its registers as they were
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use super::*;
use crate::sched::record::Record;
use crate::task::Pid;

/// The question the one hold asks about the running task.
#[derive(Clone, Copy)]
pub(super) enum How {
    /// Does a wake go ahead of it by the order's wake rule (ADR-0096)? A syscall's or a device
    /// line's exit.
    Preempt,
    /// It asked to give the hart up: queue it behind every task waiting here.
    Yield,
    /// Its timer or a resched IPI: back into the order, and on again only if the pick would
    /// hand it back.
    Tick,
}

/// The task a user-mode interrupt found running on this hart, if its scheduling record can
/// carry it off the kernel lock: a task (not PID 0), on a hart that is in its scheduler loop,
/// which is where a task given up sends the hart.
pub(super) fn interrupted() -> Option<&'static Record> {
    let me = crate::sched::runs_here();
    if me == Pid::KERNEL || !crate::cpu_main::sched_loop_entered(crate::smp::cpu_current_id()) {
        return None;
    }
    crate::sched::record::get(me)
}

/// An interrupt's exit. Task `rec` (this hart's, from [`interrupted`]) is saved from `frame`,
/// then given up as `how` says. `true`: it went, and `frame` sends this hart into its loop.
/// `false`: `frame` is untouched and the task runs on.
#[track_caller]
pub(super) fn give_up_here(frame: &mut TrapFrame, rec: &Record, how: How) -> bool {
    // The whole state comes first, before the hold that may queue the task: once it is queued,
    // another hart may take it and must find it. Its FP and vector states were saved at the
    // trap's entry.
    *rec.frame_mut() = *frame;
    give_up(frame, how)
}

/// A syscall's exit. Its record frame already holds what the thread resumes with (the body's
/// registers, its result, its advanced pc). The thread is given up as `how` says, or `frame`
/// takes that saved frame.
#[track_caller]
pub(super) fn exit_saved(frame: &mut TrapFrame, rec: &Record, how: How) {
    if !give_up(frame, how) {
        *frame = *rec.frame();
    }
}

/// The one hold: the queue operation, with `enter_kernel_space` inside it when the task is
/// queued. A queued task is any hart's to take, kill and reap. If it went, this hart goes into
/// its loop.
#[track_caller]
fn give_up(frame: &mut TrapFrame, how: How) -> bool {
    let off = crate::hart_spaces::enter_kernel_space;
    let mut order = Scheduler::unlocked();
    let gone = match how {
        How::Preempt => order.preempt_if_ready(off),
        How::Yield => order.yield_if_waiting(off),
        How::Tick => order.tick_give_up(off),
    };
    if gone {
        leave(frame);
    }
    gone
}

/// This hart runs its task no more: it returns into its scheduler loop.
#[track_caller]
pub(super) fn leave(frame: &mut TrapFrame) {
    crate::task::set_current_here(Pid::KERNEL);
    crate::cpu_main::stage_idle_reentry_frame(frame);
}
