// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: process control of a CHILD (TASK-0333 6d, ADR-0082, RFC-0111): `task_resume` (32),
//! `task_suspend` (65), `task_kill` (66) and `task_squeeze` (69, 6f-1, ADR-0087). The authority
//! is parentage, checked here for all four — before 6d `task_resume` enqueued any pid. An order
//! names a process: the child and every thread of it; the parent is a process too (ADR-0105) —
//! whichever of its threads asks, and never over a thread of its own. `task_kill` additionally needs the child's
//! `killable` bit, which its parent set at `exec_vmo` (apps yes, services no); the kernel's last
//! resort (6e) honours the same bit. `task_squeeze` needs the child parked (every task frozen
//! and off every hart) and takes only the objects that are the child's alone.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Stable (syscall numbers)
//! TEST_COVERAGE: `tests_process.rs` (`test_reject_resume_foreign_task`,
//!   `test_reject_suspend_non_child`, `test_reject_kill_non_child`, `test_reject_kill_unkillable`);
//!   QEMU `KSELFTEST: task freeze ok`, `SELFTEST: task kill ok`, `KSELFTEST: task squeeze ok`
//!   (the squeeze's refusals: not a child, not parked, a shared or device-bound object)

use super::ipc_ctx::{Ipc, IpcResult, Outcome};
use super::*;
use crate::task::{ExitReason, ResumeOutcome};

/// The child process the order names, or `InvalidTarget` (ESRCH): not a live child process of
/// the caller's process.
fn child_of_caller(ctx: &Context<'_>, args: &Args) -> SysResult<task::Pid> {
    child_of(ctx.tasks.current_process(), args)
}

/// [`child_of_caller`] for a body that takes no kernel lock: `process` is the caller's process
/// (ADR-0105: the process is the parent, whichever thread asks), and the order names a
/// process — never a thread of the caller's own. Only a parent reaps its child, so the answer
/// holds for the caller's whole syscall: the pid is no other task's meanwhile.
fn child_of(process: task::Pid, args: &Args) -> SysResult<task::Pid> {
    let pid = task::Pid::from_raw(args.get(0) as u32);
    if !task::TaskTable::facade().is_live_child_process_of(pid, process) {
        return Err(Error::InvalidTarget);
    }
    Ok(pid)
}

/// Resumes (or thaws) a child process: the child and every thread of it — or starts one thread
/// of the caller's own process. With no kernel lock (TASK-0330 P10): each task's own locks.
pub(super) fn task_resume(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    let process = ipc.process();
    let pid = task::Pid::from_raw(args.get(0) as u32);
    let mut tasks = task::TaskTable::facade();
    if !tasks.is_live_child_of(pid, process) {
        return Err(Error::InvalidTarget);
    }
    match tasks.thaw_process(pid, process, &mut Scheduler::unlocked(), ipc.router) {
        Ok(resumed) => Ok(Outcome::Done(resumed)),
        Err(ResumeOutcome::EnqueueRejected) => Err(Error::RunQueueFull),
        Err(_) => Err(Error::InvalidTarget),
    }
}

pub(super) fn sys_task_resume(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = task_resume(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}

/// Freezes a child process: the child and every thread of it. Returns how many tasks parked
/// here (a running one parks where its hart next passes the order). Idempotent. With no
/// kernel lock, as `task_resume`.
pub(super) fn task_suspend(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    let process = ipc.process();
    let pid = child_of(process, args)?;
    let mut tasks = task::TaskTable::facade();
    let outcome = tasks.freeze_process(pid, process, &mut Scheduler::unlocked(), ipc.router);
    Ok(Outcome::Done(outcome.frozen + outcome.deferred))
}

pub(super) fn sys_task_suspend(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = task_suspend(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}

/// Squeezes one batch of a parked child's private lazy pages (ADR-0087, RFC-0100 §5): pages of
/// zeroes dropped, the rest recorded compressed, a touch brings them back. Args: (pid, from_va,
/// out_ptr, out_len) → the next va (`0`: done); the batch record at `out_ptr`. `ESRCH`: not a
/// live child; `EBUSY`: a task of the child is not parked; `EINVAL`: `from_va` unaligned or the
/// record buffer short; `EFAULT`: the buffer is not the caller's memory.
pub(super) fn sys_task_squeeze(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    use crate::mm::squeeze::{Batch, BATCH_BYTES};
    let pid = child_of_caller(ctx, args)?;
    let (from_va, out_ptr, out_len) = (args.get(1), args.get(2), args.get(3));
    if from_va % PAGE_SIZE != 0 || out_len < BATCH_BYTES {
        return Err(AddressSpaceError::InvalidArgs.into());
    }
    ensure_user_range(ctx, out_ptr, BATCH_BYTES, UserAccess::Write)?;
    if !ctx.tasks.process_parked(pid, ctx.scheduler) {
        return Err(Error::ResourceBusy);
    }
    let handle = ctx.tasks.task(pid).and_then(|t| t.address_space()).ok_or(Error::InvalidTarget)?;
    let allowed = squeezable(ctx, pid, handle)?;
    let mut batch = Batch::default();
    let child = (handle, pid);
    let next = crate::mm::squeeze::run(ctx.address_spaces, child, from_va, &allowed, &mut batch);
    // Through the caller's page table: the boot proof drives this from the kernel's own space.
    super::user_copy::write_user(ctx, out_ptr, &batch.encode())?;
    Ok(next)
}

/// The objects of `handle`'s space — `pid`'s process's — a squeeze (and the swap stage's export,
/// ADR-0088) may take (`vmo_lifetime::squeeze_allowed`): the objects of its lazy regions, each
/// mapped by one region of its space and by no other space, named by no capability outside its
/// process.
pub(super) fn squeezable(
    ctx: &Context<'_>,
    pid: task::Pid,
    handle: crate::mm::AsHandle,
) -> SysResult<alloc::vec::Vec<u32>> {
    // A copy: the walk below asks every space (this one too) and the capability tables. The
    // handle was read from `pid`'s record a moment ago, under no kernel lock: the space held
    // here is `pid`'s, or — its process died and the slot went to another — nobody's to take.
    let regions = {
        let space = ctx.address_spaces.get(handle)?;
        if !space.owned_by(pid) {
            return Err(Error::InvalidTarget);
        }
        space.va_space().regions().to_vec()
    };
    let mut allowed = alloc::vec::Vec::new();
    for region in regions.iter().filter(|r| r.lazy) {
        let id = region.vmo;
        if allowed.contains(&id) {
            continue;
        }
        let here = regions.iter().filter(|r| r.vmo == id).count();
        let elsewhere = crate::mm::vmo::mapping::spaces(id) > 1;
        let named = ctx.tasks.vmo_named_outside(pid, id);
        let facts = crate::mm::vmo::squeeze::facts(id, here, elsewhere, named);
        if facts.is_some_and(|f| crate::vmo_lifetime::squeeze_allowed(&f).is_ok()) {
            allowed.push(id);
        }
    }
    Ok(allowed)
}

/// Kills a child process (`ExitReason::Killed`, code -9): refused unless the child is
/// `killable`. The threads go with the leader; the parent hears through its child-death
/// endpoint and reaps the zombie like any other.
/// With no kernel lock (TASK-0330 P10): a parked child's funnel runs here, on the caller's
/// hart, each object under its own lock; a running child's on the hart that runs it.
pub(super) fn task_kill(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    use super::process_kill::{By, KillOutcome};
    // The authority — the caller's live child, and killable — is read in the hold that looks
    // at the child and claims its exit (`kill_task`).
    let pid = task::Pid::from_raw(args.get(0) as u32);
    match super::process_kill::kill_task(
        &mut task::TaskTable::facade(),
        ipc.router,
        &mut Scheduler::unlocked(),
        ipc.exit_tables(),
        pid,
        By::Parent(ipc.process()),
        -9,
        ExitReason::Killed,
    ) {
        KillOutcome::Done => Ok(Outcome::Done(0)),
        KillOutcome::Deferred => Ok(Outcome::Done(1)),
        KillOutcome::Gone => Err(Error::InvalidTarget),
        KillOutcome::Denied => Err(Error::Capability(CapError::PermissionDenied)),
    }
}

pub(super) fn sys_task_kill(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = task_kill(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}
