// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a hart delivers without the kernel lock (TASK-0330 P4, ADR-0102), each part
//! under its objects' own locks:
//! - the deadline walk (its own sequence, over the records);
//! - the timer caps that fired (the timer table, the router, record wakes);
//! - the device lines this hart can claim (`LINES`, the router, record wakes).
//! They run in that order, because the caps' re-arm reads the walk's exact gate and never
//! passes the preemption tick (`runtime::rearm_own`). A user-mode timer interrupt runs all
//! three before its task's turn; a user-mode device interrupt runs the lines alone; a hart's
//! idle loop runs all three, timed by part (`deliver_idle`), whenever something is due.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU lanes: `SELFTEST: wait deadline ok`, `KSELFTEST: timer cap …`,
//!   `SELFTEST: timed coalesce ok`, `KSELFTEST: irq off boot hart ok`, the input chain, the
//!   rank-check lane; the walk's rules on the host (`sync::noted_bound`)
//! INVARIANTS: interrupts stay masked throughout, as inside the kernel lock, since an S-mode
//!   interrupt on this hart would find its own walk or stash take half done; no ranked lock is
//!   held at the entry or left held at the return
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use super::*;
use crate::sync::spin_irq::IrqOffGuard;

/// The objects a delivery works on: `kmain`'s, named once (`ipc_entry::install`).
pub(super) struct Delivery {
    pub(super) router: &'static ipc::Router,
    pub(super) waitsets: &'static crate::waitset::WaitsetTable,
    pub(super) fences: &'static crate::fence::FenceTable,
    pub(super) timer: &'static dyn Timer,
    pub(super) timers: &'static crate::timer::HartTimers,
}

/// Delivers what is due on this hart: the gated deadline walk, then the fired timer caps, then
/// the device lines (its stash first). Returns how many tasks the walk woke, timer caps fired
/// and lines went to a driver; `None` before the trap runtime named its objects.
pub(super) fn deliver_here() -> Option<usize> {
    deliver(|_, _, _| {})
}

/// The idle loop's delivery (TASK-0330 P4): `deliver_here`'s parts, each part's time recorded
/// for the idle delivery split (`lock_share::record_deliver`). Same return.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub(crate) fn deliver_idle() -> Option<usize> {
    deliver(crate::lock_share::record_deliver)
}

/// The walk, the caps, the lines, masked as one; `note` gets each part's start and ticks.
fn deliver(note: impl Fn(crate::lock_share::DeliverPart, u64, u64)) -> Option<usize> {
    use crate::arch::riscv::read_time;
    use crate::lock_share::DeliverPart;
    let objects = super::ipc_entry::delivery()?;
    let _masked = IrqOffGuard::new();
    let t_walk = read_time();
    let woke =
        crate::syscall::api::expire_deadlines(objects.router, objects.waitsets, objects.fences);
    let t_caps = read_time();
    note(DeliverPart::DeadlineWalk, t_walk, t_caps.saturating_sub(t_walk));
    let mut queues = Scheduler::unlocked();
    let fired = process_expired_timers(objects.timer, objects.timers, objects.router, &mut queues);
    let t_lines = read_time();
    note(DeliverPart::Caps, t_caps, t_lines.saturating_sub(t_caps));
    let lines = crate::irq::dispatch_external(objects.router);
    note(DeliverPart::Lines, t_lines, read_time().saturating_sub(t_lines));
    Some(woke + fired + lines)
}

/// The device lines alone, for a user-mode device interrupt. `false` before the runtime: the
/// caller stashes the line.
pub(super) fn lines_here() -> bool {
    let Some(objects) = super::ipc_entry::delivery() else {
        return false;
    };
    let _masked = IrqOffGuard::new();
    let _ = crate::irq::dispatch_external(objects.router);
    true
}
