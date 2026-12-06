// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the one entry of a user thread's syscall (TASK-0330 P2, whole since P10; ADR-0102).
//! No syscall takes a kernel lock: there is none. The frequent calls are one body each over
//! `syscall::api::ipc_ctx::Ipc` — the caller's scheduling record, the router, the tables and
//! the address spaces, each behind its own lock (`ipc_ctx::body` is the list: send, receive,
//! call, reply, the waits, a mapping and an unmap, the copies into and out of an object,
//! `yield`, a capability's clone and close, the timers, the console). Every other call — a
//! spawn, an exec, a capability's transfer, the orders of a process — and a body that asks for
//! its handler (a page of the caller's to commit first, the deadline walk due) runs through
//! the trap domain's syscall table ([`whole`]), on the same per-object locks: its context names
//! the task table's facade and the run queues' handle, which hold nothing.
//!
//! How it ends: a return value goes into the thread's saved frame and the trap returns to it.
//! Or a task that this syscall woke goes ahead of it (ADR-0096): the thread is requeued and the
//! hart returns into its scheduler loop, whose pick is the switch. That exit is shared with the
//! interrupts' (`leave`). A blocked or exited thread's hart returns into its loop as well; from
//! the block on, the record belongs to whoever wakes it. A handler picks no task and enters no
//! space: the loop is the one dispatcher. The objects are named here once and lent to the
//! deliveries (`deliver`) and the exits (`exit_objects`).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: every QEMU lane's ladder (each `SELFTEST:` rung is syscalls through here;
//!   `KSELFTEST: ipc call budget`), the rank-check lane (no ranked lock is held past a
//!   syscall); the bodies' parts on the host (`sync::wait_word`, `user_walk`, `ipc`)
//! INVARIANTS: the frame is saved into the record before the call runs and is complete before
//!   the thread can leave this hart; after a block, an exit or a requeue this hart touches
//!   neither, and is on the kernel's own space from the hold that gave the thread up
//!   (`mm::hart_spaces`); user mode is entered from a hart's scheduler loop alone, so a syscall
//!   trap always finds its task's record
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use super::errno::{encode_error, errno, ENOSYS};
use super::leave::How;
use super::*;
use crate::syscall::api::ipc_ctx::{self, Ipc, Outcome};
use crate::task::Pid;

/// The objects an IPC body works on: `kmain`'s, for the kernel's whole life.
struct Objects {
    router: NonNull<ipc::Router>,
    waitsets: NonNull<crate::waitset::WaitsetTable>,
    fences: NonNull<crate::fence::FenceTable>,
    timer: &'static dyn Timer,
    spaces: NonNull<AddressSpaceManager>,
    timers: NonNull<crate::timer::HartTimers>,
}

// SAFETY: the objects are reached through shared references only, each guards its state with
// its own locks, and `kmain` never drops them; the timer reads the hart's clock.
unsafe impl Send for Objects {}
// SAFETY: as above.
unsafe impl Sync for Objects {}

static OBJECTS: spin::Once<Objects> = spin::Once::new();

/// Names the objects, once, when the trap runtime is installed.
pub(super) fn install(
    router: &ipc::Router,
    waitsets: &crate::waitset::WaitsetTable,
    fences: &crate::fence::FenceTable,
    timer: &'static dyn Timer,
    spaces: &AddressSpaceManager,
    timers: &crate::timer::HartTimers,
) {
    OBJECTS.call_once(|| Objects {
        router: NonNull::from(router),
        waitsets: NonNull::from(waitsets),
        fences: NonNull::from(fences),
        timer,
        spaces: NonNull::from(spaces),
        timers: NonNull::from(timers),
    });
    // The address a stall line's spin tag names while a hart waits for the timer table.
    log_info!(target: "timer", "KINIT: timer table at 0x{:x}", timers.lock_at());
}

/// The objects a delivery without the kernel lock works on (`deliver`); `None` before
/// `install`.
pub(super) fn delivery() -> Option<super::deliver::Delivery> {
    let objects = OBJECTS.get()?;
    // SAFETY: `install` named live objects that `kmain` never drops; shared references only,
    // each object behind its own locks.
    unsafe {
        Some(super::deliver::Delivery {
            router: objects.router.as_ref(),
            waitsets: objects.waitsets.as_ref(),
            fences: objects.fences.as_ref(),
            timer: objects.timer,
            timers: objects.timers.as_ref(),
        })
    }
}

/// The router and the tables a death touches, for an exit funnel that takes no kernel lock (an
/// order's execution, a fault's kill); `None` before `install`.
pub(crate) fn exit_objects(
) -> Option<(&'static ipc::Router, crate::syscall::api::ExitTables<'static>)> {
    let objects = OBJECTS.get()?;
    // SAFETY: `install` named live objects that `kmain` never drops; shared references only,
    // each object behind its own locks.
    unsafe {
        Some((
            objects.router.as_ref(),
            crate::syscall::api::ExitTables {
                hart_timers: objects.timers.as_ref(),
                waitsets: objects.waitsets.as_ref(),
                fences: objects.fences.as_ref(),
                address_spaces: objects.spaces.as_ref(),
            },
        ))
    }
}

/// How a served syscall leaves its hart.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
enum End {
    /// The value goes into the thread's saved frame, past its `ecall`; the thread is then
    /// given up as the `How` says, or runs on.
    Return(usize, How),
    /// Off this hart — blocked, or exited: its record is not this hart's to touch.
    Off,
    /// Nothing is written: the thread runs its `ecall` again (an order left for it runs first
    /// at that entry; a swapped page it parked on moved on meanwhile).
    Again,
}

/// Serves the user syscall in `frame`. Afterwards `frame` is what the trap returns to: the
/// thread with its result, the thread at its `ecall` again, or this hart's scheduler loop.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub(super) fn serve(frame: &mut TrapFrame) {
    let me = crate::sched::runs_here();
    let task = super::leave::interrupted().filter(|rec| rec.space().is_some());
    let (Some(objects), Some(rec)) = (OBJECTS.get(), task) else {
        return refuse(frame, me);
    };
    // ADR-0082: an order left for this thread (a kill, a freeze) runs before its syscall does,
    // whichever syscall it is — from the frame its thaw resumes at.
    if rec.pending().is_some() {
        *rec.frame_mut() = *frame;
        if super::pending::run_free(rec) {
            return super::leave::leave(frame);
        }
    }
    // SAFETY: `install` named live objects that `kmain` never drops; shared references only.
    let ipc = unsafe {
        Ipc {
            me,
            rec,
            router: objects.router.as_ref(),
            waitsets: objects.waitsets.as_ref(),
            fences: objects.fences.as_ref(),
            timer: objects.timer,
            timers: objects.timers.as_ref(),
            spaces: objects.spaces.as_ref(),
        }
    };
    // ADR-0085: a memory level or a swap notice this hart left pending since its last look
    // goes out here, where it holds no lock.
    if crate::mm::pressure_endpoint::pending() {
        crate::mm::pressure_endpoint::dispatch(ipc.router);
    }
    // The thread's whole state, from here on: what a block leaves behind and a wake resumes.
    *rec.frame_mut() = *frame;
    record(frame);
    let nr = frame.x[17];
    let args =
        Args::new([frame.x[10], frame.x[11], frame.x[12], frame.x[13], frame.x[14], frame.x[15]]);
    let t0 = riscv::register::time::read() as u64;
    let end = match ipc_ctx::body(nr) {
        Some(body) => match body(&ipc, &args) {
            Ok(Outcome::Done(value)) => End::Return(value, How::Preempt),
            Ok(Outcome::Yielded) => End::Return(0, How::Yield),
            Ok(Outcome::Blocked(_) | Outcome::Gone) => End::Off,
            Err(err) => End::Return(encode_error(err), How::Preempt),
            // Its body changed nothing and asks for its handler.
            Ok(Outcome::Locked) => whole(&ipc, nr, &args),
        },
        // No body of its own.
        None => whole(&ipc, nr, &args),
    };
    assert!(crate::sync::ranked::holds_none(), "ranked lock held past a syscall");
    super::budgets::note_long_call(t0, nr);
    match end {
        End::Off => super::leave::leave(frame),
        End::Again => {}
        End::Return(value, how) => {
            // The saved frame first — a call may have written registers there (a short reply)
            // — and complete before the thread can be queued: another hart may take it there.
            let saved = rec.frame_mut();
            saved.x[10] = value;
            saved.sepc = saved.sepc.wrapping_add(4);
            // Requeued, the thread is any hart's to take, kill and reap: this hart leaves its
            // space in the hold that queues it. Kept, the trap returns to the saved frame.
            super::leave::exit_saved(frame, rec, how);
        }
    }
}

/// The syscall through its trap domain's table, handler and all. A caller the handler blocked
/// or ended is only named by it (`Blocked`, `TaskExit`): this hart then runs it no more. Kept
/// out of line: its context and the table's call are not the IPC bodies' to pay for at the
/// entry (the round trip's budget, `KSELFTEST: ipc call budget`).
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
#[inline(never)]
fn whole(ipc: &Ipc<'_>, nr: usize, args: &Args) -> End {
    let Some(table) = runtime_domain(ipc.rec.trap_domain()) else {
        return End::Return(errno(ENOSYS), How::Preempt);
    };
    let (mut tasks, mut scheduler) = (task::TaskTable::facade(), Scheduler::unlocked());
    let mut ctx = api::Context::new(
        &mut scheduler,
        &mut tasks,
        ipc.router,
        ipc.spaces,
        ipc.timer,
        ipc.timers,
        ipc.waitsets,
        ipc.fences,
    );
    // SAFETY: `install_runtime` named a table that `kmain` never drops; a shared reference.
    let out = unsafe { table.as_ref() }.dispatch(nr, &mut ctx, args);
    let how = if ctx.yield_after { How::Yield } else { How::Preempt };
    // ADR-0088: a call that touched a swapped page parks its caller until the pager brings the
    // page back, and runs again then.
    let out = match out {
        Err(SysError::PageIn { token, slot }) => Err(api::swap::park_caller(ipc.me, token, slot)),
        out => out,
    };
    // ADR-0085: a level this call's allocations or frees crossed is delivered now — never from
    // inside the pool.
    if crate::mm::pressure_endpoint::pending() {
        crate::mm::pressure_endpoint::dispatch(ipc.router);
    }
    match out {
        // The exit funnel took the caller off this hart, whatever the handler answers.
        _ if crate::sched::runs_here() != ipc.me => End::Off,
        Err(SysError::Blocked | SysError::TaskExit) => End::Off,
        Err(SysError::Reschedule) => End::Again,
        Ok(value) => End::Return(value, how),
        Err(err) => End::Return(encode_error(err), How::Preempt),
    }
}

/// A syscall trap on a hart that runs no task or is not in its scheduler loop. User mode is
/// entered from that loop alone, so this is a defect of the kernel: named (the first few) and
/// answered `ENOSYS`, past the `ecall`.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
#[cold]
fn refuse(frame: &mut TrapFrame, me: Pid) {
    static NAMED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    if NAMED.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4 {
        log_error!(
            target: "trap",
            "KINIT: FAIL syscall outside a task (nr={} pid={} cpu{})",
            frame.x[17],
            me.as_raw(),
            crate::smp::cpu_current_id().as_index()
        );
    }
    frame.x[10] = errno(ENOSYS);
    frame.sepc = frame.sepc.wrapping_add(4);
}
