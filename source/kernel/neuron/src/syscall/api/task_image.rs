// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the ONE exit funnel — every way a task dies (`sys_exit`, a trap kill, a
//! fail-fast) ends here, and what the task held goes back here (RFC-0100 §1, TASK-0333 6a:
//! an object dies with its last capability). The funnel returns the process image to the
//! arena (RFC-0075 8e — bump-only images once exhausted it after a handful of launches),
//! closes the endpoints the task OWNED (RFC-0005), frees the timers, waitsets and fences it
//! owned exactly as a `cap_close` of each would, drops its capability table, and judges every
//! endpoint the table named: a receiver whose last peer left is woken to `PeerClosed`
//! (RFC-0079), a sender whose last receiver left likewise, and an endpoint nothing names any
//! more is destroyed. Last, the death itself is an EVENT: the parent's bound endpoint gets one
//! `OP_CHILD_EXITED` frame (the shape of a timer's fire), so the reaper of record (execd,
//! RFC-0081) wakes on it instead of sweeping on its next request. The VMOs the table named
//! are freed at the reap, once the address space is gone (`mm::reclaim`). Before any of that,
//! the exit ends the process's device tenures (ADR-0109): what it named to a device and what
//! ends with it is parked, not freed, until the device's next driver claims it.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `ImageAllocs` host unit tests (image_allocs.rs); `KSELFTEST: task exit
//!   releases ok (…)` and `KSELFTEST: child exit notify ok` each boot; the board's
//!   open/close series (`KINIT: vm reclaim (… by=reap)` after every close).
//! INVARIANTS:
//!   - Called only for a task that is already a Zombie (purged from the
//!     scheduler, never dispatched again), so no hart executes these pages.
//!   - Only USER image/stack ranges are returned — never page tables, never
//!     kernel mappings; a hart idling with a stale `satp` keeps running
//!     kernel text, which is not part of any returned range.

use crate::image_allocs::ImageAllocs;
use crate::sched::Scheduler;
use crate::task::{Pid, TaskTable};

use super::observe_wake_outcome;

/// Returns every recorded block to the frame pool. Reports bytes reclaimed;
/// a refused block is the pool's own event line (never retried — a wrong
/// free would corrupt the pool).
pub fn release_image(allocs: &ImageAllocs) -> usize {
    let mut bytes = 0usize;
    let rejected = 0usize;
    for block in allocs.iter() {
        crate::mm::frame_pool::free(block);
        bytes = bytes.saturating_add(block.size() as usize);
    }
    if rejected != 0 || allocs.untracked() != 0 {
        // Honest accounting: memory we could NOT return stays allocated.
        log_error!(
            "IMAGE-RECLAIM incomplete: rejected={} untracked={} reclaimed=0x{:x}",
            rejected,
            allocs.untracked(),
            bytes
        );
    } else if bytes != 0 {
        // RFC-0068: process teardown is a perpetual runtime event → DEBUG.
        log_debug!(target: "exec", "IMAGE-RECLAIM 0x{:x} bytes ({} ranges)", bytes, allocs.len());
    }
    bytes
}

/// The kernel tables a death touches besides the task table and the router: the objects a
/// task owns by pid (freed like a `cap_close` of each), handed to the funnel by every caller.
#[derive(Clone, Copy)]
pub struct ExitTables<'a> {
    pub hart_timers: &'a crate::timer::HartTimers,
    pub waitsets: &'a crate::waitset::WaitsetTable,
    pub fences: &'a crate::fence::FenceTable,
    /// ADR-0082: a thread of a dead process is released by its own exit (nobody waits for it).
    /// Shared: each space is behind its own lock, and a funnel takes no kernel lock.
    pub address_spaces: &'a crate::mm::AddressSpaceManager,
}

/// The op byte of the frame a child's death writes into its parent's bound endpoint
/// (`SYSCALL_CHILD_EXIT_BIND`). Payload: `pid: u32le, code: i32le, reason: u32le` — the
/// reason word is `ExitReason::wire_bits` (ADR-0056), the same word `wait` returns.
pub const OP_CHILD_EXITED: u8 = 0x31;

/// Exits the current task and releases what it held — the single funnel every exit path
/// uses, so no teardown can forget an object. The caller states WHY the task dies (ADR-0056)
/// so `wait` and the parent's notification carry kernel truth instead of an ambiguous code.
///
/// TASK-0324 P7-b — death wakes: the dying task's SEND caps are dropped with its table, so
/// every endpoint it was the last PEER of is scanned exactly like a `cap_close` would scan
/// it, and a receiver blocked there with EOF opted in is woken to return `PeerClosed`. Before
/// this, `sys_cap_close` ran that scan and exit did not — a client waiting on a reply from a
/// server that died stayed blocked forever, which is why every client carried a timeout.
pub fn exit_current_and_release(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    status: i32,
    reason: crate::task::ExitReason,
) {
    let exiting = tasks.current_pid();
    exit_task_and_release(tasks, router, scheduler, tables, exiting, status, reason);
}

/// The funnel for a named task: the current one on its own exit, or one no hart is running
/// on a kill (ADR-0082 — a task running elsewhere is killed by its own hart at its next trap
/// entry, through this same function). A process leader's exit takes its threads; a thread
/// whose leader is gone is released here, since nobody will ever wait for it.
pub fn exit_task_and_release(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    exiting: Pid,
    status: i32,
    reason: crate::task::ExitReason,
) {
    // The claim comes first (TASK-0330 P10): one funnel per task. Not `Live`: another funnel
    // has it — a killer that found it parked — or it is dead already.
    let Some(claimed) = tasks.claim_exit(exiting) else { return };
    funnel(tasks, router, scheduler, tables, Dying { pid: exiting, status, reason }, claimed);
}

/// The boot proof's exit in its two steps (ADR-0105): the claim, then `between` — what a
/// thread of the process finds while the funnel has its table — then the funnel. `false`: the
/// task was not `Live`.
pub(crate) fn selftest_exit_in_two_steps(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    exiting: Pid,
    between: impl FnOnce(&mut TaskTable),
) -> bool {
    let Some(claimed) = tasks.claim_exit(exiting) else { return false };
    between(tasks);
    let dying = Dying { pid: exiting, status: 0, reason: crate::task::ExitReason::Voluntary };
    funnel(tasks, router, scheduler, tables, dying, claimed);
    true
}

/// The task a funnel tears down, and the exit it publishes.
#[derive(Clone, Copy)]
pub(super) struct Dying {
    pub pid: Pid,
    pub status: i32,
    pub reason: crate::task::ExitReason,
}

/// The funnel of a claimed task, in this order (TASK-0330 P10, ADR-0082): its thread state;
/// the end of its device tenures (ADR-0109), before anything it held goes;
/// the teardown, each object under its own lock; its threads killed; its children disowned;
/// the leave — its own hart goes onto the kernel's space and gives the record up; the
/// publish; the parent told, or — nobody waits for it — the release. The publish follows the
/// leave: a parent on another hart reaps a zombie at once, and the reap frees a space no hart
/// may still be on.
pub(super) fn funnel(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    dying: Dying,
    claimed: crate::task::exit::Claimed,
) {
    let Dying { pid: exiting, status, reason } = dying;
    let crate::task::exit::Claimed { claim, caps, notify, image } = claimed;
    // Its own hart's exit (the syscall, an order, a fault), or a killer's of a parked task.
    let own = exiting == tasks.current_pid();
    tasks.settle_exit(exiting, tables.fences);
    // TASK-0363 P3: its reservation's share is its right's again.
    crate::sched::reserve::release(exiting);
    // ADR-0109: a process's exit ends its tenures before anything it held is closed or dropped,
    // so memory it named that ends with it finds its device without a steward and is parked.
    // A thread's pid is no steward's: its end changes nothing.
    crate::mm::devices::steward_gone(exiting.as_raw());
    // Every endpoint the table held a capability to, judged after the drop with one reading of
    // its header each (RFC-0102): the
    // receivers' EOF, the senders' `PeerClosed`, the reclaim.
    // Pinned: the ids stay the endpoints' while a closer off the kernel lock drops beside it.
    let mut named = alloc::vec::Vec::new();
    caps.endpoint_pins(&mut named);
    // RFC-0005 lifecycle: the endpoints this task OWNED close with it, their waiters woken
    // (every exit path, not only the voluntary one — a fault kill left them alive before).
    // Their headers are held from before the close to after the forget (`ipc_reclaim`).
    let mut owned = alloc::vec::Vec::new();
    router.owned_alive_ids(exiting.as_raw(), &mut owned);
    let headers: alloc::vec::Vec<_> = owned.iter().map(|&id| router.held_counts(id)).collect();
    let mut woken = router.close_endpoints_for_owner(exiting.as_raw());
    for id in &owned {
        super::ipc_reclaim::forget_dead(tables.waitsets, tables.hart_timers, *id);
    }
    drop(headers);
    router.remove_waiter_from_all(exiting.as_raw());
    // The objects it owned by pid: a `cap_close` of each would free them; its death does.
    let timers = tables.hart_timers.free_owned_by(exiting.as_raw());
    let waitsets = tables.waitsets.free_owned_by(exiting.as_raw());
    let fence_waiters = tables.fences.free_owned_by(exiting.as_raw());
    woken.extend(fence_waiters);
    // What the table named is remembered for the reap (RFC-0100 §1): the caps go now, the
    // objects nobody else names or maps go with the address space.
    let mut orphans = alloc::vec::Vec::new();
    caps.vmo_ids(&mut orphans);
    drop(caps);
    // A dead task hears of no child: the endpoint it bound is held no longer.
    drop(notify);
    let mut endpoints = 0usize;
    for pin in &named {
        endpoints += usize::from(super::eof_scan::judge_dropped(
            router,
            tables.waitsets,
            tables.hart_timers,
            pin.id(),
            "exit",
        ));
    }
    drop(named);
    // What its endpoints still carried when they closed (RFC-0112): each a `cap_close`.
    super::eof_scan::release_in_flight(router, tables.waitsets, tables.hart_timers, "exit");
    for pid in woken {
        observe_wake_outcome(tasks.wake(Pid::from_raw(pid), scheduler));
    }
    if timers != 0 || waitsets != 0 || endpoints != 0 {
        log_debug!(
            target: "task",
            "TASK-RELEASE pid={} timers={} waitsets={} endpoints={}",
            exiting.as_raw(),
            timers,
            waitsets,
            endpoints
        );
    }
    let _ = release_image(&image);
    // ADR-0082: a process is its address space. The leader's death takes every thread of it
    // (the list its exit's claim took: parked ones here, running ones where their hart next
    // passes the order).
    let members = &claim.threads;
    let taken =
        super::process_kill::kill_members(tasks, router, scheduler, tables, exiting, members);
    if taken != 0 {
        tasks.note_threads_taken(exiting, taken);
        static EXITS: crate::console_tx::burst::Burst = crate::console_tx::burst::Burst::new();
        if let Some(skipped) = crate::log::admit(&EXITS) {
            let pid = exiting.as_raw();
            log_info!(target: "task", "KINIT: process exit (pid={} threads={}){}", pid, taken, skipped);
        }
    }
    // Nobody will wait for its children: a zombie among them is released here.
    tasks.disown_children(exiting, &claim.children, tables.address_spaces);
    // The leave: this hart runs the task no more and is off its space before anyone can read
    // the exit. A parked task's hart left when it gave the task up.
    if own {
        crate::hart_spaces::enter_kernel_space();
        tasks.set_current(Pid::KERNEL);
        scheduler.purge(exiting);
    }
    if tasks.publish_exit(exiting, claim.leader, orphans, status, reason) {
        // A thread whose leader is gone, a child whose parent died first: released now.
        tasks.release_orphan(exiting, tables.address_spaces);
    } else if let Some(parent) = claim.parent.map(Pid::from_raw) {
        // The parent may wait for exactly this child: every exit path wakes it here, the one
        // funnel. Then the death as an event, into the endpoint it bound.
        tasks.wake_parent_waiter(parent, exiting, scheduler);
        notify_parent(tasks, router, scheduler, parent, exiting, status, reason);
    }
}

/// The death as an event: one `OP_CHILD_EXITED` frame into the endpoint the parent bound
/// (`SYSCALL_CHILD_EXIT_BIND`), a receiver woken like a timer's fire wakes one. Non-blocking:
/// a full queue drops THIS frame, and the parent's sweep (`wait_nohang`) on the next one
/// still reaps every zombie — the frame is a wake, the zombie table is the truth.
fn notify_parent(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    parent: Pid,
    child: Pid,
    status: i32,
    reason: crate::task::ExitReason,
) {
    // Held for the send: the id stays that endpoint's while the parent dies beside it.
    let Some(pin) = tasks.task(parent).and_then(|parent| parent.exit_notify()) else { return };
    let endpoint = pin.id();
    let mut payload = [0u8; 13];
    payload[0] = OP_CHILD_EXITED;
    payload[1..5].copy_from_slice(&child.as_raw().to_le_bytes());
    payload[5..9].copy_from_slice(&status.to_le_bytes());
    payload[9..13].copy_from_slice(&reason.wire_bits().to_le_bytes());
    let header = crate::ipc::header::MessageHeader::new(
        0,
        endpoint,
        OP_CHILD_EXITED as u16,
        0,
        payload.len() as u32,
    );
    let msg = crate::ipc::Message::new(header, crate::ipc::Payload::from_slice(&payload), None);
    if router.send(endpoint, msg).is_ok() {
        if let Ok(Some(waiter)) = router.pop_recv_waiter(endpoint) {
            observe_wake_outcome(tasks.wake(Pid::from_raw(waiter), scheduler));
        }
    } else {
        log_debug!(target: "task", "CHILD-EXIT notify dropped pid={}", child.as_raw());
    }
}

/// Trap-handler funnel: the kernel killed the current task on a trap
/// (`ExitReason::Fault`, cause = scause low byte or a synthetic ≥0xF0 code). A thread's fault
/// is its process's (ADR-0105): the process ends with it.
pub fn exit_current_faulted(
    tasks: &mut TaskTable,
    router: &crate::ipc::Router,
    scheduler: &mut Scheduler,
    tables: ExitTables<'_>,
    cause: u8,
) {
    super::process_kill::exit_process_and_release(
        tasks,
        router,
        scheduler,
        tables,
        -22,
        crate::task::ExitReason::Fault { cause },
    );
}
