// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `SYSCALL_DEVICE_CLAIM` (79, RFC-0134, ADR-0109, TASK-0377) — a driver's statement
//! that its device, after its own reset, holds no address of pool memory except what is named
//! to it from now on. The caller's process becomes the device's steward: the only one
//! `vmo_runs` answers for that device. The claim then frees what a previous driver left parked
//! for this device alone and answers those bytes. The rule is `crate::device_tenure` (pure,
//! host-tested), the stewards live in `mm::devices`, the parked objects in `mm::vmo::parked`.
//! Served by the syscall table's handler only: a driver claims once at its start, so the call
//! has no body among the trap entry's frequent ones (`ipc_ctx::body`) — both ways run on the
//! same per-object locks.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `device_tenure` host tests (the reject matrix, the interleavings); QEMU
//!   `KSELFTEST: device tenure ok (…)`; every DMA driver's start on every boot
//! INVARIANTS: the device counts as claimed BEFORE the parked objects are walked; no lock is
//!   held across the walk or the line; a process whose exit is claimed claims nothing.

use super::*;
use crate::device_tenure::{admit_claim, ClaimRefusal};

fn refusal(refused: ClaimRefusal) -> Error {
    match refused {
        ClaimRefusal::NoDevice => Error::Capability(CapError::PermissionDenied),
        ClaimRefusal::Flags => AddressSpaceError::InvalidArgs.into(),
        ClaimRefusal::Held => Error::ResourceBusy,
    }
}

/// The claim of the device in the current task's `device_slot`: the bytes it freed. The
/// syscall's core, so the kernel selftests claim their synthetic devices by the same door.
pub(crate) fn claim_device(
    ctx: &mut Context<'_>,
    device_slot: usize,
    flags: usize,
) -> SysResult<usize> {
    let ipc = ctx.ipc()?;
    let device = ipc.caps().device(device_slot).ok();
    admit_claim(device.is_some(), flags).map_err(refusal)?;
    let dev = device.ok_or(Error::Capability(CapError::PermissionDenied))?;
    // The steward is the process, whichever of its threads claims (ADR-0105).
    let process = ipc.process();
    let lives = || crate::sched::record::get(process).is_some_and(|leader| leader.is_live());
    let changed = crate::mm::devices::claim(dev, process.as_raw(), lives).map_err(refusal)?;
    // The device reads claimed from here: what ends beside the walk is freed by its own end.
    let (bytes, objects) = crate::mm::vmo::parked::claimed(dev);
    if changed {
        log_info!(
            target: "mm",
            "KINIT: device claim (dev={} pid={} freed={} objects={})",
            dev,
            process.as_raw(),
            bytes,
            objects
        );
    }
    Ok(bytes)
}

/// `SYSCALL_DEVICE_CLAIM` (79). Args: (device_slot, flags = 0). Answers the bytes freed.
/// `EPERM`: the slot holds no device capability with MAP. `EINVAL`: a flag bit is set.
/// `EBUSY`: another living process is the device's steward.
pub(super) fn sys_device_claim(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    claim_device(ctx, args.get(0), args.get(1))
}
