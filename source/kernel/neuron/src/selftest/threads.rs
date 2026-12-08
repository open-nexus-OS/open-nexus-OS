// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a thread is not a principal (TASK-0364 P2, ADR-0105, RFC-0124) — at boot, through
//! the real syscall table and the records. `KSELFTEST: thread shares the process ok (`: a thread
//! reads its process's capability table and carries its name; what it creates is the process's
//! (a fence it makes is owned by the leader's pid), what it spawns is the process's child, and
//! it orders that child with the process's authority. The refusals: a capability handed into a
//! thread — by its own process or by its process's parent — and a process order over a thread
//! of the caller's own (`test_reject_cap_transfer_into_a_thread`); a thread of another process
//! waited for (`test_reject_join_a_thread_of_another_process`); and, between the claim of a
//! process's exit and its funnel, a thread of it finds no capability and puts none into a table
//! nobody tears down (`test_reject_a_thread_of_a_dying_process_reaches_its_table`).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the `KSELFTEST:` lines below, every QEMU lane; the rules host-tested in
//!   `crate::cap_rules`, `cap/tests_prop.rs` and `task::life`

use super::Context;
use crate::cap::{CapError, Capability, CapabilityKind, Held, Rights};
use crate::syscall::{
    api, Args, Error as SysError, SyscallTable, SYSCALL_CAP_TRANSFER, SYSCALL_FENCE_CREATE,
    SYSCALL_TASK_SUSPEND,
};
use crate::task::{Pid, TransferError, WaitError};
use crate::{log_error, log_info};

/// The slot of the process's table the proof reads through its thread.
const HELD: usize = 58;
/// The process's name (a number no service has).
const NAME: u64 = 0x7468_7265_6164_7321;

fn said(name: &str, ok: bool) {
    if ok {
        log_info!(target: "selftest", "KSELFTEST: {} ok", name);
    } else {
        log_error!(target: "selftest", "KSELFTEST: {} FAIL", name);
    }
}

pub(super) fn run_thread_selftests(ctx: &mut Context<'_>) {
    ctx.tasks.set_current(Pid::KERNEL);
    let process = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    if let Some(leader) = ctx.tasks.task(process) {
        leader.set_service_id(NAME);
    }
    let thread = ctx.tasks.selftest_create_dummy_thread(process, ctx.scheduler);
    // What the thread spawns is the process's child; a stranger with a child of its own.
    let child = ctx.tasks.selftest_create_dummy_task(thread, ctx.scheduler);
    let foreign = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let _foreigns = ctx.tasks.selftest_create_dummy_task(foreign, ctx.scheduler);
    let fence = Capability { kind: CapabilityKind::Fence(u32::MAX), rights: Rights::MANAGE };
    let staged = Held::plain(fence).is_ok_and(|held| {
        ctx.tasks.caps_of_mut(process).is_some_and(|mut caps| caps.set(HELD, held).is_ok())
    });
    if !staged {
        log_error!(target: "selftest", "KSELFTEST: thread shares the process FAIL (stage)");
        return;
    }

    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    let ctx = &mut sys;
    let call = |ctx: &mut api::Context<'_>, number: usize, args: [usize; 3]| {
        table.dispatch(number, ctx, &Args::new([args[0], args[1], args[2], 0, 0, 0]))
    };
    let held_by = |ctx: &api::Context<'_>, pid: Pid| {
        ctx.tasks.caps_of(pid).and_then(|caps| caps.get(HELD).ok()).map(|cap| cap.kind)
    };

    // One table, one name.
    let rec = ctx.tasks.task(thread);
    let one_table = held_by(ctx, thread) == Some(fence.kind)
        && rec.is_some_and(|rec| rec.process_pid() == process && rec.service_id() == NAME);
    // What the thread creates is the process's.
    ctx.tasks.set_current(thread);
    let made = call(ctx, SYSCALL_FENCE_CREATE, [0; 3]).ok();
    let made_id = made.and_then(|slot| match ctx.tasks.caps_of(process)?.get(slot).ok()?.kind {
        CapabilityKind::Fence(id) => Some(crate::fence::FenceId(id)),
        _ => None,
    });
    let owner = made_id.is_some_and(|id| ctx.fences.owned_by(id, process.as_raw()));
    // What it spawned is the process's child, and it orders it as the process does.
    let parent = ctx.tasks.task(child).and_then(|task| task.parent()) == Some(process);
    let orders = call(ctx, SYSCALL_TASK_SUSPEND, [child.as_raw() as usize, 0, 0]) == Ok(1);

    // Nothing is handed into a thread, and no order names a thread of the caller's own.
    let into = [thread.as_raw() as usize, HELD, Rights::MANAGE.bits() as usize];
    let denied = Err(SysError::Transfer(TransferError::Capability(CapError::PermissionDenied)));
    ctx.tasks.set_current(process);
    // The control: the same capability lands in the process's child process.
    let lands =
        call(ctx, SYSCALL_CAP_TRANSFER, [child.as_raw() as usize, into[1], into[2]]).is_ok();
    let own = lands && call(ctx, SYSCALL_CAP_TRANSFER, into) == denied;
    let own_order = call(ctx, SYSCALL_TASK_SUSPEND, [thread.as_raw() as usize, 0, 0])
        == Err(SysError::InvalidTarget);
    ctx.tasks.set_current(Pid::KERNEL);
    let staged_above = Held::plain(fence).is_ok_and(|held| {
        ctx.tasks.caps_of_mut(Pid::KERNEL).is_some_and(|mut caps| caps.set(HELD, held).is_ok())
    });
    let parents = staged_above && call(ctx, SYSCALL_CAP_TRANSFER, into) == denied;
    if let Some(mut caps) = ctx.tasks.caps_of_mut(Pid::KERNEL) {
        let _ = caps.take(HELD);
    }

    // A thread of another process is nobody's to wait for.
    ctx.tasks.set_current(foreign);
    let join = ctx.tasks.reap_child(Some(thread), ctx.address_spaces);
    let foreign_join = join == Err(WaitError::NoSuchPid);

    // The process's exit, in its two steps: while the funnel has the table its thread finds
    // nothing and leaves nothing.
    ctx.tasks.set_current(Pid::KERNEL);
    let fences = ctx.fences.len();
    let mut dying = (false, false);
    let tables = api::ExitTables {
        hart_timers: ctx.hart_timers,
        waitsets: ctx.waitsets,
        fences: ctx.fences,
        address_spaces: ctx.address_spaces,
    };
    let exited = api::selftest_exit_in_two_steps(
        ctx.tasks,
        ctx.router,
        ctx.scheduler,
        tables,
        process,
        |tasks| {
            let caps = tasks.caps_of(thread);
            dying.0 = caps.is_some_and(|caps| !caps.live() && caps.get(HELD).is_err());
            let put = Held::plain(fence).ok().zip(tasks.caps_of_mut(thread));
            dying.1 = put.is_some_and(|(held, mut caps)| {
                caps.try_allocate(held).is_err() && caps.capacity() == 0
            });
        },
    );
    // Its death took its thread and what the thread made for it.
    let taken = ctx.tasks.task(thread).is_some_and(|task| !task.is_live());
    let freed = ctx.fences.len() + 1 == fences;

    if one_table && owner && parent && orders {
        log_info!(
            target: "selftest",
            "KSELFTEST: thread shares the process ok (table=1 name=1 owner=1 parent=1 orders=1)"
        );
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: thread shares the process FAIL (table={} owner={} parent={} orders={})",
            one_table,
            owner,
            parent,
            orders
        );
    }
    said("test_reject_cap_transfer_into_a_thread", own && parents && own_order);
    said("test_reject_join_a_thread_of_another_process", foreign_join);
    said(
        "test_reject_a_thread_of_a_dying_process_reaches_its_table",
        exited && dying.0 && dying.1 && taken && freed,
    );
}
