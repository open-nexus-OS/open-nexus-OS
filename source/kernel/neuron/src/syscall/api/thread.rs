// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a thread's start and its end (TASK-0364 P4, RFC-0124 §4, ADR-0105) — the two
//! syscalls a process's threads are made with, each with no kernel lock: the stack is a region
//! of the caller's space behind that space's lock, the birth one hold of the process's lock
//! and the thread's own (`task::thread`).
//!
//! `thread_spawn(entry, arg0, arg1, stack_bytes, flags)` answers the new thread's id — the
//! one `wait` joins. The kernel makes the stack: `stack_bytes` rounded up to pages, within
//! `thread_rules`' bounds, a guard page below it. The caller names no address space (the
//! thread runs in the caller's), no stack pointer and no capability slot: there is nothing a
//! caller could get wrong for another process, and nothing to hand to the thread before it
//! runs — it reaches its process's one table.
//!
//! `thread_exit(status)` ends the calling thread alone; `exit` (11) ends the process from any
//! of its threads. The leader's `thread_exit` is the process's exit.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `thread_rules` (host: `test_reject_thread_stack_out_of_bounds`); `SELFTEST:
//!   thread tls ok`, `thread stack guard ok`, `thread join ok`, `thread stack bounds ok`
//! INVARIANTS: a refused start leaves no region; a set flag bit and a stack outside the bounds
//!   are refused, never clamped; the stack is charged to the thread's process (ADR-0118) — a
//!   refused start, for the limit or any later cause, leaves the charge as it was

use super::ipc_ctx::{Ipc, IpcResult, Outcome};
use super::*;
use crate::mm::vm_ops::StackError;
use crate::task::{ExitReason, TaskTable, ThreadStart};

/// `SYSCALL_THREAD_SPAWN` (75). Args: (entry, arg0, arg1, stack_bytes, flags).
pub(super) fn thread_spawn(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    let entry = VirtAddr::instr_aligned(args.get(0))
        .filter(|entry| entry.raw() != 0 && entry.raw() < crate::mm::USER_VADDR_LIMIT)
        .ok_or(AddressSpaceError::InvalidArgs)?;
    let stack_len = crate::thread_rules::stack_len(args.get(3), args.get(4))
        .map_err(|_| AddressSpaceError::InvalidArgs)?;
    // ADR-0091: userspace never starts a supervisor's thread — the kernel's own task starts
    // none through a syscall.
    if ipc.process() == task::Pid::KERNEL {
        return Err(Error::Capability(CapError::PermissionDenied));
    }
    let space = ipc.space()?;
    // ADR-0118: the thread's process pays for the stack; past its limit the start is refused
    // (`EDQUOT`) before a region or an object exists.
    let payer = super::vmo::payer(ipc.process());
    let stack = crate::mm::vm_ops::map_stack(ipc.spaces, space, stack_len, payer.as_ref())
        .map_err(|err| match err {
            StackError::Over(over) => super::vmo::over_limit(payer.as_deref(), over),
            StackError::Op(err) => err.into(),
        })?;
    let start = ThreadStart {
        entry,
        args: [args.get(1), args.get(2)],
        // One image, one global pointer: the caller's own, as its trap saved it.
        gp: ipc.rec.frame().x[3],
        stack,
    };
    // ADR-0105: the process is the parent of its threads, whichever of them starts one. The
    // stack is the thread's from here: a refused start gives it back.
    let pid = TaskTable::facade().start_thread(
        ipc.process(),
        start,
        &mut Scheduler::unlocked(),
        ipc.spaces,
    )?;
    Ok(Outcome::Done(pid.as_index()))
}

pub(super) fn sys_thread_spawn(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = thread_spawn(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}

/// `SYSCALL_THREAD_EXIT` (76). Args: (status). The calling thread ends; its process runs on,
/// and whichever of its threads `wait`s for this one reads `status`. From the leader this is
/// the process's exit — the one exit funnel takes its threads.
pub(super) fn thread_exit(ipc: &Ipc<'_>, args: &Args) -> IpcResult {
    super::exit_current_and_release(
        &mut TaskTable::facade(),
        ipc.router,
        &mut Scheduler::unlocked(),
        ipc.exit_tables(),
        args.get(0) as i32,
        ExitReason::Voluntary,
    );
    Ok(Outcome::Gone)
}

pub(super) fn sys_thread_exit(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = thread_exit(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}
