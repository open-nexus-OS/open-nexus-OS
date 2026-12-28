// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: device tenure on the real kernel (ADR-0109, RFC-0134, TASK-0377).
//! `KSELFTEST: device tenure ok (parked=… freed=…)` proves the rule against the real tables,
//! the real exit funnel and the syscall table, with two processes that hold one synthetic
//! device: A claims it and names an object to it, B's claim beside the living A is refused and
//! so is B's naming; A exits and is reaped — its object answers to no id and its frames are not
//! in the pool; B's naming is still refused until B claims; B's claim answers exactly the
//! object's bytes and the pool has exactly its frames more. The rule itself is host-tested
//! (`crate::device_tenure`).
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU marker ladder (`KSELFTEST: device tenure ok (`)

use super::Context;
use crate::cap::{CapError, Capability, Held};
use crate::dma_reach::DmaReach;
use crate::mm::vmo::{self, VmoError, VmoKind};
use crate::mm::{frame_pool, PAGE_SIZE};
use crate::syscall::{api, Args, Error as SysError, SyscallTable, SYSCALL_DEVICE_CLAIM};
use crate::task::{ExitReason, Pid, TaskTable};

/// The synthetic record's index (`vmo_runs::synthetic_record`), above the other proofs'.
const DEVICE_INDEX: usize = 8;
/// The object A names to the device.
const NAMED_BYTES: usize = 3 * PAGE_SIZE;

/// The device capability and an object's, each in a fresh slot of `pid`: `(device, object)`.
fn give(
    tasks: &mut TaskTable,
    pid: Pid,
    device: Capability,
    object: Held,
) -> Option<(usize, usize)> {
    let mut caps = tasks.caps_of_mut(pid)?;
    let device = caps.allocate(Held::plain(device).ok()?).ok()?;
    Some((device, caps.allocate(object).ok()?))
}

fn claim(
    table: &SyscallTable,
    sys: &mut api::Context<'_>,
    slot: usize,
    flags: usize,
) -> Result<usize, SysError> {
    table.dispatch(SYSCALL_DEVICE_CLAIM, sys, &Args::new([slot, flags, 0, 0, 0, 0]))
}

/// The current task names the first page of the object in `object` to the device in `device`.
fn name(sys: &mut api::Context<'_>, object: usize, device: usize) -> Result<usize, SysError> {
    let mut out = [(0u64, 0u64); 4];
    api::resolve_runs(sys, object, device, 0, PAGE_SIZE, &mut out)
}

fn free_frames() -> usize {
    frame_pool::stats().map_or(0, |stats| stats.free)
}

pub(super) fn run_device_tenure_selftest(ctx: &mut Context<'_>) {
    let fail =
        |step: &str| log_error!(target: "selftest", "KSELFTEST: device tenure FAIL ({})", step);
    ctx.tasks.set_current(Pid::KERNEL);
    let a = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let b = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let reach = DmaReach::ALL;
    let (Ok((named, a_first)), Ok((spare, b_first))) = (
        vmo::create(NAMED_BYTES, VmoKind::Anon, &reach, None),
        vmo::create(PAGE_SIZE, VmoKind::Anon, &reach, None),
    ) else {
        return fail("create");
    };
    // One record, one capability to it in each process: what a restarted driver is granted.
    let (dev, device) = super::vmo_runs::synthetic_record(DEVICE_INDEX, reach);
    let (Some((a_dev, a_obj)), Some((b_dev, b_obj))) =
        (give(ctx.tasks, a, device, a_first), give(ctx.tasks, b, device, b_first))
    else {
        return fail("caps");
    };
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
    let sys = &mut sys_ctx;
    let denied = Err(SysError::Capability(CapError::PermissionDenied));

    // A claims and names. The door's refusals: a flag bit, a slot that holds no device.
    sys.tasks.set_current(a);
    let claimed = claim(&table, sys, a_dev, 0) == Ok(0);
    let reject_flags = claim(&table, sys, a_dev, 1)
        == Err(SysError::AddressSpace(crate::mm::AddressSpaceError::InvalidArgs));
    let reject_no_device = claim(&table, sys, a_obj, 0) == denied;
    let named_by_steward = name(sys, a_obj, a_dev) == Ok(1);
    // B holds the same device beside the living steward: no claim, no naming.
    sys.tasks.set_current(b);
    let reject_held = claim(&table, sys, b_dev, 0) == Err(SysError::ResourceBusy);
    let reject_stranger = name(sys, b_obj, b_dev) == denied;

    // A ends and is reaped: its object is dead to every id, and parked.
    let (_, parked_before) = vmo::parked::stats();
    sys.tasks.set_current(a);
    api::exit_current_and_release(
        sys.tasks,
        sys.router,
        sys.scheduler,
        api::ExitTables {
            hart_timers: sys.hart_timers,
            waitsets: sys.waitsets,
            fences: sys.fences,
            address_spaces: sys.address_spaces,
        },
        0,
        ExitReason::Voluntary,
    );
    sys.tasks.set_current(Pid::KERNEL);
    let reaped = sys.tasks.reap_child(Some(a), sys.address_spaces).is_ok();
    let parked = vmo::parked::stats().1.saturating_sub(parked_before);
    let gone =
        vmo::with(named, |_| ()).is_none() && vmo::destroy(named) == Err(VmoError::NoSuchObject);

    // The device has no steward: B's naming is refused until B claims. The claim answers the
    // parked bytes, and the pool has exactly those frames more than before it.
    sys.tasks.set_current(b);
    let reject_unclaimed = name(sys, b_obj, b_dev) == denied;
    let free_before = free_frames();
    let freed = claim(&table, sys, b_dev, 0).unwrap_or(0);
    let returned = free_frames().saturating_sub(free_before) * PAGE_SIZE;
    let named_after_claim = name(sys, b_obj, b_dev) == Ok(1);
    let settled = vmo::parked::stats().1 == parked_before;

    // B lets go of its object while it is the steward: freed at once. Then the record goes.
    sys.tasks.set_current(Pid::KERNEL);
    if let Some(mut caps) = sys.tasks.caps_of_mut(b) {
        let _ = caps.take(b_obj);
        let _ = caps.take(b_dev);
    }
    let let_go = vmo::destroy(spare) == Ok(vmo::Ended::Freed(PAGE_SIZE));
    let retired = crate::mm::devices::retire(dev).is_ok();

    let refusals = [reject_flags, reject_no_device, reject_held, reject_stranger, reject_unclaimed];
    let refused = refusals.iter().filter(|held| **held).count();
    let lived = claimed && named_by_steward && reaped && gone && named_after_claim && settled;
    if parked == NAMED_BYTES
        && freed == parked
        && returned == parked
        && refused == refusals.len()
        && lived
        && let_go
        && retired
    {
        log_info!(
            target: "selftest",
            "KSELFTEST: device tenure ok (parked={} freed={})",
            parked,
            freed
        );
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: device tenure FAIL (parked={} freed={} returned={} refusals={:?} claimed={} named={} reaped={} gone={} named_after_claim={} settled={} let_go={} retired={})",
            parked,
            freed,
            returned,
            refusals,
            claimed,
            named_by_steward,
            reaped,
            gone,
            named_after_claim,
            settled,
            let_go,
            retired
        );
    }
}
