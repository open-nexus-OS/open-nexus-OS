// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a trap entry does to the hart's CURRENT task before anything else runs on
//! its behalf: the orders (TASK-0333 6d, ADR-0082). Another hart leaves a `Pending::Kill` or a
//! `Pending::Freeze` while this task runs here, and rings a resched IPI. The order is checked at
//! the two entries a user task has into the kernel: the syscall path (`handle_ecall`) and the
//! interrupt path (timer tick, IPI). This is how a signal is delivered on the return to user
//! mode. A frozen task's trap re-executes on the thaw (its `sepc` is not advanced). An order
//! runs under the kernel lock, which an interrupt takes only when one is left (`run_order`).
//! Here, too, is the syscall exit's switch under the lock. The interrupts' preemption takes no
//! lock (TASK-0330 P4: `leave`).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU SMP lanes (`KSELFTEST: task freeze ok`, `KSELFTEST: process exit takes
//!   threads ok` with a running worker thread)

use super::*;
use crate::sched::record::Record;
use crate::task::Pending;

/// The syscall entry's check, from the syscall context.
pub(crate) fn run_pending_in(
    frame: &mut TrapFrame,
    ctx: &mut crate::syscall::api::Context<'_>,
) -> bool {
    run_pending_for_current(
        frame,
        ctx.tasks,
        ctx.router,
        ctx.scheduler,
        ctx.address_spaces,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    )
}

/// An interrupt entry's check from user mode (TASK-0330 P4). The kernel lock is taken (as
/// `holder`) only when the record of the interrupted task `task` holds an order, or when no
/// record carries the task off the lock (`leave::interrupted` found none). `true`: the task
/// left this hart and `frame` is staged, so the trap returns at once.
pub(super) fn run_order(frame: &mut TrapFrame, holder: usize, task: Option<&Record>) -> bool {
    if task.is_some_and(|rec| rec.pending().is_none()) {
        return false;
    }
    let Ok(mut kernel) = KernelGuard::acquire_as(holder) else {
        return false;
    };
    let (scheduler, tasks, router, spaces, _timer, hart_timers, waitsets, fences) = kernel.parts();
    run_pending_for_current(frame, tasks, router, scheduler, spaces, hart_timers, waitsets, fences)
}

/// The syscall exit's switch (ADR-0096): a task of a class above the caller's that this
/// syscall woke (an IPC send, a notify, a fence signal) runs at this trap exit — the caller is
/// requeued behind its class and the pick is the higher class's. The caller's saved frame
/// already holds its return value and its advanced pc, so only the pick is staged; the
/// epilogue's load does the rest. A caller the syscall blocked or switched away from is no
/// longer current and is left be.
pub(crate) fn stage_wake(ctx: &mut crate::syscall::api::Context<'_>, old_pid: crate::types::Pid) {
    stage_yield(ctx, old_pid);
    if ctx.tasks.current_pid() == old_pid {
        if let Some(next) = ctx.scheduler.switch_if_ready() {
            ctx.tasks.set_current(next);
        }
    }
}

/// The syscall exit's yield (TASK-0363 P2 S2): the caller asked to give up the hart, and its
/// frame now holds its return value and its advanced pc — requeued behind its class only now, so
/// the hart that takes it next (a thief included) finds the frame complete.
fn stage_yield(ctx: &mut crate::syscall::api::Context<'_>, old_pid: crate::types::Pid) {
    if core::mem::take(&mut ctx.yield_after) && ctx.tasks.current_pid() == old_pid {
        if let Some(next) = ctx.scheduler.give_way(true) {
            ctx.tasks.set_current(next);
        }
    }
}

/// Executes the current task's pending order, if any, and stages the switch to the next
/// runnable task into `frame`. Returns `true` when the current task was taken off this hart —
/// the caller returns to the trap epilogue without touching the task again.
///
/// `frame` holds the task's live registers (the syscall path saved them already; saving them
/// again is harmless).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pending_for_current(
    frame: &mut TrapFrame,
    tasks: &mut task::TaskTable,
    router: &ipc::Router,
    scheduler: &mut Scheduler,
    spaces: &mut AddressSpaceManager,
    hart_timers: &crate::timer::HartTimers,
    waitsets: &crate::waitset::WaitsetTable,
    fences: &crate::fence::FenceTable,
) -> bool {
    let cur = tasks.current_pid();
    if cur == crate::types::Pid::KERNEL {
        return false;
    }
    let Some(order) = tasks.take_pending(cur) else {
        return false;
    };
    if let Some(task) = tasks.task_mut(cur) {
        *task.frame_mut() = *frame;
    }
    match order {
        Pending::Kill => {
            crate::syscall::api::exit_current_and_release(
                tasks,
                router,
                scheduler,
                crate::syscall::api::ExitTables {
                    hart_timers,
                    waitsets,
                    fences,
                    address_spaces: spaces,
                },
                -9,
                crate::task::ExitReason::Killed,
            );
            scheduler.purge(cur);
            scheduler.finish_current();
        }
        Pending::Freeze => tasks.freeze_current(scheduler),
    }
    switch_to_next(frame, tasks, router, scheduler, spaces, hart_timers, waitsets, fences);
    true
}

/// Picks the next runnable task for this hart and stages its frame (its space activated); a
/// task whose space cannot be activated is killed and skipped. With nothing runnable the hart
/// re-enters its own scheduler loop. Shared with the fault path's park on a swapped page
/// (`fault::fill_user_fault`, ADR-0088).
#[allow(clippy::too_many_arguments)]
pub(super) fn switch_to_next(
    frame: &mut TrapFrame,
    tasks: &mut task::TaskTable,
    router: &ipc::Router,
    scheduler: &mut Scheduler,
    spaces: &mut AddressSpaceManager,
    hart_timers: &crate::timer::HartTimers,
    waitsets: &crate::waitset::WaitsetTable,
    fences: &crate::fence::FenceTable,
) {
    for _ in 0..8 {
        let Some(next) = scheduler.schedule_next() else { break };
        tasks.set_current(next);
        #[cfg(not(feature = "selftest_no_satp"))]
        if let Some(handle) = tasks.task(next).and_then(|t| t.address_space()) {
            if spaces.activate(handle).is_err() {
                crate::syscall::api::exit_current_killed(
                    tasks,
                    router,
                    scheduler,
                    crate::syscall::api::ExitTables {
                        hart_timers,
                        waitsets,
                        fences,
                        address_spaces: spaces,
                    },
                );
                scheduler.purge(next);
                scheduler.finish_current();
                continue;
            }
        }
        if let Some(task) = tasks.task(next) {
            *frame = *task.frame();
            return;
        }
    }
    park_hart(frame, tasks, spaces);
}

/// Nothing runnable on this hart: it has no task now. It leaves the space of the task it ran
/// for the kernel's own — that task's reap, on any hart, frees its page table, and a hart still
/// running on it walks freed frames at its next translation miss (the 4-hart panics and board
/// freezes of 2026-11-11, hidden while a polling service gave every idle hart work to steal).
/// Then it re-enters THIS hart's scheduler loop (A3), never PID 0's stale frame: that is the
/// boot hart's S-mode context, and a secondary `sret`ing into it fell silent
/// (`tlb shootdown ack timeout … activity=class1:0xd10`, hart 2 after killing the fault-probe
/// with an empty queue, 2026-09-08). The syscall path makes the same switch in `handle_ecall`.
pub(super) fn park_hart(
    frame: &mut TrapFrame,
    tasks: &mut task::TaskTable,
    spaces: &AddressSpaceManager,
) {
    tasks.set_current(crate::types::Pid::KERNEL);
    #[cfg(not(feature = "selftest_no_satp"))]
    if let Some(kernel) = tasks.task(crate::types::Pid::KERNEL).and_then(|t| t.address_space()) {
        let _ = spaces.activate(kernel);
    }
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    if crate::cpu_main::sched_loop_entered(crate::smp::cpu_current_id()) {
        crate::cpu_main::stage_idle_reentry_frame(frame);
        return;
    }
    if let Some(task) = tasks.task(crate::types::Pid::KERNEL) {
        *frame = *task.frame();
    }
}
