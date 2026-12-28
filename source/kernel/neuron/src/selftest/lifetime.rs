// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Boot-time proofs of "an object dies with its last capability" and "a death is an
//! event" (RFC-0100 §1, TASK-0333 6a), against the real tables and the real syscall table —
//! and of their sender's side (TASK-0339): a sender that found a queue full is told once when
//! it has room, or when nobody can drain it any more, through a waitset (never by parking);
//! a non-blocking EOF-opted receiver learns of its last peer's death (the closed window's
//! app-host parked forever before this, measured on the board); a send into an endpoint no
//! RECV capability names returns `PeerClosed`; a task's exit frees the timers, waitsets,
//! fences and endpoints it owned and the endpoint only it named; a child's exit writes one
//! `OP_CHILD_EXITED` frame into the endpoint its parent bound.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the `KSELFTEST:` lines below, every QEMU lane (`scripts/qemu-test.sh`)

use super::Context;
use crate::cap::{CapabilityKind, Rights};
use crate::ipc::{header::MessageHeader, IpcError, Message, Payload};
use crate::syscall::{
    api, Args, Error as SysError, SyscallTable, SYSCALL_CAP_CLOSE, SYSCALL_CHILD_EXIT_BIND,
    SYSCALL_IPC_RECV_V1, SYSCALL_WAITSET_ADD, SYSCALL_WAITSET_CREATE, SYSCALL_WAITSET_WAIT,
};
use crate::task::{ExitReason, Pid};

/// Bootstrap cap slots above the waitset selftest's (49..51).
const RECV_SLOT: usize = 52;
const SEND_SLOT: usize = 53;
const NOTIFY_SLOT: usize = 54;
/// `IPC_SYS_NONBLOCK | IPC_SYS_EOF`.
const RECV_NONBLOCK_EOF: usize = 1 | 4;
/// The receiver's buffers: one lazy page of its own space (ADR-0077 — the kernel touches user
/// memory only through a checked range, so a recv's buffers must be real, mapped memory).
const USER_SCRATCH: usize = 0x1000;

/// Give the selftest task `pid` a space with one lazy page at `USER_SCRATCH`.
fn scratch_space(ctx: &mut Context<'_>, pid: Pid) -> bool {
    use crate::mm::{vmo, PageFlags, PAGE_SIZE};
    let Ok(handle) = ctx.address_spaces.create() else { return false };
    let reach = crate::dma_reach::DmaReach::ALL;
    // Held here until the region names it; then by the region alone.
    let Ok((object, first)) = vmo::create(PAGE_SIZE, vmo::VmoKind::Lazy, &reach, None) else {
        return false;
    };
    let flags = (PageFlags::VALID | PageFlags::USER | PageFlags::READ | PageFlags::WRITE).bits();
    let recorded = ctx.address_spaces.get(handle).is_ok_and(|mut space| {
        let (va, len) = (USER_SCRATCH, PAGE_SIZE);
        crate::mm::space_regions::record_lazy(&mut space, va, len, flags, object).is_ok()
    });
    drop(first);
    recorded
        && ctx.address_spaces.attach(handle, pid).is_ok()
        && ctx.tasks.task(pid).map(|task| task.set_address_space(Some(handle))).is_some()
}

fn frame(ep: u32) -> Message {
    let payload = [0xa5u8; 4];
    let header = MessageHeader::new(0, ep, 1, 0, payload.len() as u32);
    Message::new(header, Payload::from_slice(&payload), None)
}

fn give(ctx: &mut Context<'_>, pid: Pid, slot: usize, ep: u32, rights: Rights) -> bool {
    // Minted at the live endpoint, like every capability to one (RFC-0102).
    let Ok(held) = ctx.router.mint(ep, rights) else { return false };
    ctx.tasks.caps_of_mut(pid).is_some_and(|mut caps| caps.set(slot, held).is_ok())
}

pub(super) fn run_lifetime_selftests(ctx: &mut Context<'_>) {
    run_waitset_writable(ctx);
    run_eof_nonblocking(ctx);
    run_peer_closed_send(ctx);
    run_exit_releases(ctx);
    run_child_exit_notify(ctx);
    // RFC-0112 (amendment 2026-11-02): transfers only into one's own child, REPLACE_DEAD, and
    // what a dead endpoint's queue carried released at its death.
    super::cap_rules::run_cap_rules_selftests(ctx);
    run_unmap_reclaim(ctx);
    // TASK-0333 6d (ADR-0082): the process orders and their refusals, in the same session.
    super::process_ctl::run_process_ctl_selftests(ctx);
    // TASK-0364 P2 (ADR-0105): a thread is not a principal — one table, one name, one owner.
    super::threads::run_thread_selftests(ctx);
    // TASK-0333 6e-0 (ADR-0085): the memory pressure sink — bind, the level, the refusal.
    super::pressure::run_pressure_selftests(ctx);
    super::pressure::run_purge_selftest(ctx);
    // TASK-0330 P4: a copy into or out of an object is counted at it — no seal, unlock or
    // destroy under a copy in flight; a sealed and an unlocked object refuse the copy.
    super::vmo_copy::run_vmo_copy_selftest(ctx);
    // TASK-0333 6f-0 (RFC-0100 §5): the page compressor's ratio and cost, measured here.
    super::pressure::run_compress_selftest(ctx);
    // TASK-0333 6f-1 (ADR-0087): the squeeze — the parent's order, a parked child, the way back.
    super::pressure::run_squeeze_selftest(ctx);
    // TASK-0333 6f-2 (ADR-0088): the swap stage — sealed out, parked, paged back, dropped.
    super::pressure::run_swap_selftest(ctx);
    // TASK-0352 P5–P7 (ADR-0093): the heap grows by an arena, a reservation costs nothing per
    // page, the region, capability and endpoint tables grow past their old constants.
    super::pressure::run_tables_selftests(ctx);
    run_space_held_by_hart(ctx);
    ctx.tasks.set_current(Pid::KERNEL);
}

/// TASK-0330 P6: a space a hart still runs on is not freed, and a hart that leaves runs on the
/// kernel's own. This hart enters a fresh space (the kernel half is every space's), the free is
/// refused, the hart leaves, the free goes through — the reap's order for a task that died as
/// the last owner of what its own hart ran on.
fn run_space_held_by_hart(ctx: &mut Context<'_>) {
    use crate::mm::AddressSpaceError;
    let kernel = ctx.tasks.task(Pid::KERNEL).and_then(|t| t.address_space());
    let (Some(kernel), Ok(probe)) = (kernel, ctx.address_spaces.create()) else {
        log_error!(target: "selftest", "KSELFTEST: address space held by hart FAIL (setup)");
        return;
    };
    // The probe's owner is a pid no task has and no record answers for — never PID 0: an
    // attach gives the owner's record the space, and PID 0's would lose the kernel's own.
    let owner = Pid::from_raw(u32::MAX);
    let entered = ctx.address_spaces.activate(probe).is_ok();
    // While a task owns the space the hart stays: a process reaping one of its threads runs on
    // the space it shares with it (the first cut left here and hung every thread proof).
    let _ = ctx.address_spaces.attach(probe, owner);
    ctx.address_spaces.leave(probe, kernel);
    let kept = ctx.address_spaces.hart_on(probe).is_some();
    let _ = ctx.address_spaces.detach(probe, owner);
    let refused = ctx.address_spaces.destroy(probe) == Err(AddressSpaceError::HeldByHart);
    ctx.address_spaces.leave(probe, kernel);
    let on_kernel = |spaces: &crate::mm::AddressSpaceManager| {
        spaces.hart_on(probe).is_none() && spaces.hart_on(kernel).is_some()
    };
    let left = on_kernel(ctx.address_spaces);
    // The leave a hart takes off the kernel lock (a block, a yield, a preemption in a syscall
    // that entered before it): the same hart, on the probe again, by the function they call.
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    let off_lock = {
        let again = ctx.address_spaces.activate(probe).is_ok();
        crate::hart_spaces::enter_kernel_space();
        again && on_kernel(ctx.address_spaces)
    };
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    let off_lock = true;
    // PID 0's record still names the kernel's own space: nothing above took it.
    let record = crate::sched::record::get(Pid::KERNEL)
        .and_then(|record| record.space())
        .is_some_and(|view| view.raw == kernel.to_raw());
    let freed = ctx.address_spaces.destroy(probe).is_ok();
    if entered && kept && refused && left && off_lock && record && freed {
        log_info!(target: "selftest", "KSELFTEST: address space held by hart ok");
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: address space held by hart FAIL (entered={} kept={} refused={} left={} off_lock={} record={} freed={})",
            entered,
            kept,
            refused,
            left,
            off_lock,
            record,
            freed
        );
    }
}

/// The unmap is the lifetime rule's third caller (RFC-0100 §1, TASK-0333 6b-3): an object whose
/// last capability closed while its owner's space mapped it outlives the close and dies at the
/// unmap — counted by the reclaim, gone from the table.
fn run_unmap_reclaim(ctx: &mut Context<'_>) {
    use crate::mm::{reclaim, vmo, PageFlags, PAGE_SIZE};
    use crate::syscall::{SYSCALL_VMO_CREATE, SYSCALL_VM_MAP, SYSCALL_VM_UNMAP};
    ctx.tasks.set_current(Pid::KERNEL);
    let owner = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    if !scratch_space(ctx, owner) {
        log_error!(target: "selftest", "KSELFTEST: vm unmap reclaim FAIL (space)");
        return;
    }
    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys_ctx = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    sys_ctx.tasks.set_current(owner);
    let len = 2 * PAGE_SIZE;
    let flags = (PageFlags::VALID | PageFlags::USER | PageFlags::READ | PageFlags::WRITE).bits();
    let create = Args::new([usize::MAX, len, 0, api::VMO_CREATE_NO_DEVICE, 0, 0]);
    let slot = table.dispatch(SYSCALL_VMO_CREATE, &mut sys_ctx, &create);
    let id = slot.as_ref().ok().and_then(|&slot| {
        match sys_ctx.tasks.current_caps_mut().get(slot).ok()?.kind {
            CapabilityKind::Vmo { id, .. } => Some(id),
            _ => None,
        }
    });
    let va = slot.and_then(|slot| {
        let mapped =
            table.dispatch(SYSCALL_VM_MAP, &mut sys_ctx, &Args::new([slot, 0, len, flags, 0, 0]));
        let close = Args::new([slot, 0, 0, 0, 0, 0]);
        mapped.and_then(|va| table.dispatch(SYSCALL_CAP_CLOSE, &mut sys_ctx, &close).map(|_| va))
    });
    let (Some(id), Ok(va)) = (id, va) else {
        sys_ctx.tasks.set_current(Pid::KERNEL);
        log_error!(target: "selftest", "KSELFTEST: vm unmap reclaim FAIL (create, map or close)");
        return;
    };
    let alive = vmo::with(id, |_| ()).is_some();
    let (before, bytes_before) = reclaim::stats();
    let unmapped =
        table.dispatch(SYSCALL_VM_UNMAP, &mut sys_ctx, &Args::new([va, len, 0, 0, 0, 0]));
    let gone = vmo::with(id, |_| ()).is_none();
    let (after, bytes_after) = reclaim::stats();
    sys_ctx.tasks.set_current(Pid::KERNEL);
    if alive && unmapped.is_ok() && gone && after == before + 1 && bytes_after - bytes_before == len
    {
        log_info!(target: "selftest", "KSELFTEST: vm unmap reclaim ok (bytes={})", len);
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: vm unmap reclaim FAIL (alive_after_close={} unmap={:?} gone={} reclaimed={})",
            alive,
            unmapped,
            gone,
            after - before
        );
    }
}

/// A receiver (the endpoint's owner) whose one sender wrote once and then closed its SEND
/// capability gets `PeerClosed` from a NON-BLOCKING, EOF-opted recv — the waitset shape.
fn run_eof_nonblocking(ctx: &mut Context<'_>) {
    ctx.tasks.set_current(Pid::KERNEL);
    let receiver = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let sender = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let Ok(ep) = ctx.router.create_endpoint(4, Some(receiver.as_raw())) else {
        log_error!(target: "selftest", "KSELFTEST: ipc eof nonblocking FAIL (create)");
        return;
    };
    if !give(ctx, receiver, RECV_SLOT, ep, Rights::RECV)
        || !give(ctx, sender, SEND_SLOT, ep, Rights::SEND)
    {
        log_error!(target: "selftest", "KSELFTEST: ipc eof nonblocking FAIL (caps)");
        return;
    }
    if !scratch_space(ctx, receiver) {
        log_error!(target: "selftest", "KSELFTEST: ipc eof nonblocking FAIL (space)");
        return;
    }
    // The sender was observed once (the latch), the receiver drained the frame.
    let _ = ctx.router.send(ep, frame(ep));
    let _ = ctx.router.recv(ep);
    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys_ctx = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    // The sender closes its SEND capability: the last peer is gone.
    sys_ctx.tasks.set_current(sender);
    let closed =
        table.dispatch(SYSCALL_CAP_CLOSE, &mut sys_ctx, &Args::new([SEND_SLOT, 0, 0, 0, 0, 0]));
    sys_ctx.tasks.set_current(receiver);
    let args = Args::new([RECV_SLOT, USER_SCRATCH, USER_SCRATCH, 0, RECV_NONBLOCK_EOF, 0]);
    let verdict = table.dispatch(SYSCALL_IPC_RECV_V1, &mut sys_ctx, &args);
    // ADR-0077: a pointer in the user range that the receiver's space does not map is refused
    // as EFAULT before anything is touched — no longer a kernel page fault the caller chose.
    let unmapped = Args::new([RECV_SLOT, USER_SCRATCH + 0x2000, 0, 0, RECV_NONBLOCK_EOF, 0]);
    let refused = matches!(
        table.dispatch(SYSCALL_IPC_RECV_V1, &mut sys_ctx, &unmapped),
        Err(SysError::AddressSpace(crate::mm::AddressSpaceError::BadUserMemory))
    );
    sys_ctx.tasks.set_current(Pid::KERNEL);
    match (closed, verdict) {
        (Ok(_), Err(SysError::Ipc(IpcError::PeerClosed))) => {
            log_info!(target: "selftest", "KSELFTEST: ipc eof nonblocking ok");
        }
        (closed, verdict) => log_error!(
            target: "selftest",
            "KSELFTEST: ipc eof nonblocking FAIL (close={:?} recv={:?})",
            closed,
            verdict
        ),
    }
    if refused {
        log_info!(target: "selftest", "KSELFTEST: userptr unmapped ok");
    } else {
        log_error!(target: "selftest", "KSELFTEST: userptr unmapped FAIL");
    }
}

/// One wait whose deadline has already passed: the ready member's index, or `TimedOut` — the
/// proof never blocks.
fn wait_now(
    table: &SyscallTable,
    sys: &mut api::Context<'_>,
    ws: usize,
) -> Result<usize, SysError> {
    let now = sys.timer.now() as usize;
    table.dispatch(SYSCALL_WAITSET_WAIT, sys, &Args::new([ws, now, 0, 0, 0, 0]))
}

/// TASK-0339 (RFC-0033 amendment): a sender that found a queue full arms a waitset member with
/// its SEND-only capability and is told once the queue has room — not while it is full, not
/// twice without arming again — and a queue no receiver can drain any more reports ready too
/// (the next send learns the death instead of waiting for room that never comes). The
/// compositor's shape: it never parks on a client, and never spins on one.
fn run_waitset_writable(ctx: &mut Context<'_>) {
    ctx.tasks.set_current(Pid::KERNEL);
    let receiver = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let sender = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let Ok(ep) = ctx.router.create_endpoint(1, Some(receiver.as_raw())) else {
        log_error!(target: "selftest", "KSELFTEST: waitset writable FAIL (create)");
        return;
    };
    if !give(ctx, receiver, RECV_SLOT, ep, Rights::RECV)
        || !give(ctx, sender, SEND_SLOT, ep, Rights::SEND)
    {
        log_error!(target: "selftest", "KSELFTEST: waitset writable FAIL (caps)");
        return;
    }
    let full = ctx.router.send(ep, frame(ep)).is_ok();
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
    sys.tasks.set_current(sender);
    let Ok(ws) = table.dispatch(SYSCALL_WAITSET_CREATE, &mut sys, &Args::new([0; 6])) else {
        sys.tasks.set_current(Pid::KERNEL);
        log_error!(target: "selftest", "KSELFTEST: waitset writable FAIL (waitset)");
        return;
    };
    let arm = Args::new([ws, SEND_SLOT, 0, 0, 0, 0]);
    let armed = table.dispatch(SYSCALL_WAITSET_ADD, &mut sys, &arm).is_ok();
    let timed_out =
        |r: Result<usize, SysError>| matches!(r, Err(SysError::Ipc(IpcError::TimedOut)));
    let while_full = timed_out(wait_now(&table, &mut sys, ws));
    let drained = sys.router.recv(ep).is_ok();
    let with_room = wait_now(&table, &mut sys, ws) == Ok(0);
    let spent = timed_out(wait_now(&table, &mut sys, ws));
    let rearmed = table.dispatch(SYSCALL_WAITSET_ADD, &mut sys, &arm).is_ok()
        && wait_now(&table, &mut sys, ws) == Ok(0);
    // Full again and armed; then the only receiver goes.
    let refilled = sys.router.send(ep, frame(ep)).is_ok()
        && table.dispatch(SYSCALL_WAITSET_ADD, &mut sys, &arm).is_ok();
    sys.tasks.set_current(receiver);
    let closed =
        table.dispatch(SYSCALL_CAP_CLOSE, &mut sys, &Args::new([RECV_SLOT, 0, 0, 0, 0, 0])).is_ok();
    sys.tasks.set_current(sender);
    let gone = wait_now(&table, &mut sys, ws) == Ok(0);
    let _ = table.dispatch(SYSCALL_CAP_CLOSE, &mut sys, &Args::new([ws, 0, 0, 0, 0, 0]));
    let _ = table.dispatch(SYSCALL_CAP_CLOSE, &mut sys, &Args::new([SEND_SLOT, 0, 0, 0, 0, 0]));
    sys.tasks.set_current(Pid::KERNEL);
    // A parked sender and a waitset waiting for room wait in two lists: one receive wakes both,
    // so a waitset never takes the parked sender's wake (its room would be lost to it).
    let apart = match sys.router.create_endpoint(1, Some(receiver.as_raw())) {
        Ok(ep2) => {
            let _ = sys.router.send(ep2, frame(ep2));
            let parked = sys.router.register_send_waiter(ep2, sender.as_raw()).is_ok();
            let waiting = sys.router.register_writable_waiter(ep2, receiver.as_raw()).is_ok();
            let taken = sys.router.recv(ep2).is_ok();
            api::wake_after_recv(sys.router, ep2);
            parked
                && waiting
                && taken
                && sys.router.pop_send_waiter(ep2) == Ok(None)
                && sys.router.pop_writable_waiter(ep2).is_none()
        }
        Err(_) => false,
    };
    let steps = [
        full, armed, while_full, drained, with_room, spent, rearmed, refilled, closed, gone, apart,
    ];
    match steps.iter().position(|ok| !ok) {
        None => log_info!(target: "selftest", "KSELFTEST: waitset writable ok"),
        Some(step) => log_error!(
            target: "selftest",
            "KSELFTEST: waitset writable FAIL (step={} of full,armed,while_full,drained,with_room,spent,rearmed,refilled,closed,gone,apart)",
            step
        ),
    }
}

/// Once the only RECV capability to an endpoint is closed, a send into it returns
/// `PeerClosed` — nobody can ever drain it, so no sender parks on it.
fn run_peer_closed_send(ctx: &mut Context<'_>) {
    ctx.tasks.set_current(Pid::KERNEL);
    let receiver = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let sender = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let Ok(ep) = ctx.router.create_endpoint(4, Some(receiver.as_raw())) else {
        log_error!(target: "selftest", "KSELFTEST: ipc peer closed send FAIL (create)");
        return;
    };
    if !give(ctx, receiver, RECV_SLOT, ep, Rights::RECV)
        || !give(ctx, sender, SEND_SLOT, ep, Rights::SEND)
    {
        log_error!(target: "selftest", "KSELFTEST: ipc peer closed send FAIL (caps)");
        return;
    }
    let before = ctx.router.send(ep, frame(ep)).is_ok();
    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys_ctx = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    sys_ctx.tasks.set_current(receiver);
    let closed =
        table.dispatch(SYSCALL_CAP_CLOSE, &mut sys_ctx, &Args::new([RECV_SLOT, 0, 0, 0, 0, 0]));
    sys_ctx.tasks.set_current(Pid::KERNEL);
    let after = ctx.router.send(ep, frame(ep));
    match (before, closed, after) {
        (true, Ok(_), Err(IpcError::PeerClosed)) => {
            log_info!(target: "selftest", "KSELFTEST: ipc peer closed send ok");
        }
        (before, closed, after) => log_error!(
            target: "selftest",
            "KSELFTEST: ipc peer closed send FAIL (before={} close={:?} after={:?})",
            before,
            closed,
            after
        ),
    }
}

/// A task's exit frees the timer, waitset and fence it owned, the endpoint it owned, and the
/// endpoint only it named (owned by its parent, which holds no capability to it).
fn run_exit_releases(ctx: &mut Context<'_>) {
    ctx.tasks.set_current(Pid::KERNEL);
    let parent = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let child = ctx.tasks.selftest_create_dummy_task(parent, ctx.scheduler);
    let (endpoints, timers, waitsets, fences) = (
        ctx.router.live_endpoint_count(),
        ctx.hart_timers.len(),
        ctx.waitsets.len(),
        ctx.fences.len(),
    );
    let (Ok(owned), Ok(named)) = (
        ctx.router.create_endpoint(4, Some(child.as_raw())),
        ctx.router.create_endpoint(4, Some(parent.as_raw())),
    ) else {
        log_error!(target: "selftest", "KSELFTEST: task exit releases FAIL (create)");
        return;
    };
    let objects = ctx.hart_timers.alloc(child.as_raw(), owned, 0).is_ok()
        && ctx.waitsets.alloc(child.as_raw()).is_ok()
        && ctx.fences.alloc(child.as_raw()).is_ok()
        && give(ctx, child, RECV_SLOT, owned, Rights::RECV | Rights::SEND | Rights::MANAGE)
        && give(ctx, child, SEND_SLOT, named, Rights::SEND);
    if !objects {
        log_error!(target: "selftest", "KSELFTEST: task exit releases FAIL (objects)");
        return;
    }
    ctx.tasks.set_current(child);
    api::exit_current_and_release(
        ctx.tasks,
        ctx.router,
        ctx.scheduler,
        api::ExitTables {
            hart_timers: ctx.hart_timers,
            waitsets: ctx.waitsets,
            fences: ctx.fences,
            address_spaces: ctx.address_spaces,
        },
        0,
        ExitReason::Voluntary,
    );
    ctx.tasks.set_current(Pid::KERNEL);
    let after = (
        ctx.router.live_endpoint_count(),
        ctx.hart_timers.len(),
        ctx.waitsets.len(),
        ctx.fences.len(),
    );
    let dead = !ctx.router.endpoint_alive(owned) && !ctx.router.endpoint_alive(named);
    if dead && after == (endpoints, timers, waitsets, fences) {
        log_info!(
            target: "selftest",
            "KSELFTEST: task exit releases ok (endpoints=2 timers=1 waitsets=1 fences=1)"
        );
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: task exit releases FAIL (dead={} before={:?} after={:?})",
            dead,
            (endpoints, timers, waitsets, fences),
            after
        );
    }
}

/// A parent that bound an endpoint for its children's deaths finds one `OP_CHILD_EXITED`
/// frame there after a child's exit: the pid, the code, the reason word.
fn run_child_exit_notify(ctx: &mut Context<'_>) {
    ctx.tasks.set_current(Pid::KERNEL);
    let parent = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let child = ctx.tasks.selftest_create_dummy_task(parent, ctx.scheduler);
    let Ok(notify) = ctx.router.create_endpoint(4, Some(parent.as_raw())) else {
        log_error!(target: "selftest", "KSELFTEST: child exit notify FAIL (create)");
        return;
    };
    if !give(ctx, parent, NOTIFY_SLOT, notify, Rights::RECV | Rights::SEND | Rights::MANAGE) {
        log_error!(target: "selftest", "KSELFTEST: child exit notify FAIL (caps)");
        return;
    }
    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys_ctx = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    sys_ctx.tasks.set_current(parent);
    let bound = table.dispatch(
        SYSCALL_CHILD_EXIT_BIND,
        &mut sys_ctx,
        &Args::new([NOTIFY_SLOT, 0, 0, 0, 0, 0]),
    );
    sys_ctx.tasks.set_current(child);
    api::exit_current_and_release(
        sys_ctx.tasks,
        sys_ctx.router,
        sys_ctx.scheduler,
        api::ExitTables {
            hart_timers: sys_ctx.hart_timers,
            waitsets: sys_ctx.waitsets,
            fences: sys_ctx.fences,
            address_spaces: sys_ctx.address_spaces,
        },
        7,
        ExitReason::Voluntary,
    );
    sys_ctx.tasks.set_current(Pid::KERNEL);
    let heard = sys_ctx.router.recv(notify).ok().and_then(|msg| {
        let p = msg.payload.as_slice();
        (p.len() == 13 && p[0] == api::OP_CHILD_EXITED).then(|| {
            (
                u32::from_le_bytes([p[1], p[2], p[3], p[4]]),
                i32::from_le_bytes([p[5], p[6], p[7], p[8]]),
                u32::from_le_bytes([p[9], p[10], p[11], p[12]]),
            )
        })
    });
    match (bound, heard) {
        (Ok(_), Some((pid, 7, 0))) if pid == child.as_raw() => {
            log_info!(
                target: "selftest",
                "KSELFTEST: child exit notify ok (pid={} code=7)",
                pid
            );
        }
        (bound, heard) => log_error!(
            target: "selftest",
            "KSELFTEST: child exit notify FAIL (bind={:?} heard={:?})",
            bound,
            heard
        ),
    }
}
