// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Memory syscalls split out of the former single-file api.rs:
//! sys_device_cap_create, sys_vmo_* (create/destroy/share) over the
//! page-backed objects of `mm::vmo` (TASK-0286 P3a — the arena and `VmoPool`
//! are gone) and user-slice validation helpers; who pays for a created object and the
//! refusal past its limit (ADR-0118: `payer`, `over_limit`); the copies into and out of an object
//! (`vmo_write`, `vmo_read`) are `vmo_copy`'s. (The fixed-VA sys_map/sys_mmio_map
//! were retired by RFC-0085 P6; sys_as_create/sys_as_map — a map into ANY space by
//! raw handle — by ADR-0091.)
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: neuron host tests + QEMU marker gates (just test-os / ci-os-smp)
//! ADR: docs/adr/0016-kernel-libs-architecture.md

use super::*;
use crate::accounting::charge::{Account, Over};
use crate::task::TaskTable;
use alloc::sync::Arc;

// Typed decoders for the Decode→Check→Execute syscall discipline

#[derive(Copy, Clone)]
pub(super) struct DeviceCapCreateArgsTyped {
    /// Args 0/1: the device descriptor init read from the tree
    /// (`crate::dma_reach::decode_desc`: register window, PLIC line, coherence,
    /// DMA reach) — exactly `DEVICE_DESC_BYTES`.
    desc_ptr: usize,
    desc_len: usize,
    slot_raw: usize,
}

impl DeviceCapCreateArgsTyped {
    #[inline]
    pub(super) fn decode(args: &Args) -> Result<Self, Error> {
        Ok(Self { desc_ptr: args.get(0), desc_len: args.get(1), slot_raw: args.get(2) })
    }
    #[inline]
    pub(super) fn check(&self) -> Result<(), Error> {
        // Bounded before it is read: exactly one descriptor of the layout this
        // kernel speaks, in user memory.
        if self.desc_len != crate::dma_reach::DEVICE_DESC_BYTES {
            return Err(AddressSpaceError::InvalidArgs.into());
        }
        ensure_user_slice(self.desc_ptr, self.desc_len)
    }
}

/// `vmo_create` arg 2: the object must be one physically contiguous block.
pub const VMO_CREATE_CONTIGUOUS: usize = 1;
/// `vmo_create` arg 2: the object's pages are committed on first touch (ADR-0077) — for a device,
/// from inside its reach, and a range named to it (`vmo_runs`) is committed first (ADR-0078).
/// Never with `VMO_CREATE_CONTIGUOUS` (a controller reading one base cannot fault).
pub const VMO_CREATE_LAZY: usize = 2;
/// `vmo_create` arg 3: the object is for no device.
pub const VMO_CREATE_NO_DEVICE: usize = usize::MAX;

#[derive(Copy, Clone)]
pub(super) struct VmoCreateArgsTyped {
    slot_raw: usize,
    len: usize,
    /// Arg 2: the flag word (`VMO_CREATE_CONTIGUOUS`; any other bit is refused).
    flags: usize,
    /// Arg 3 (RFC-0098 C4, TASK-0246 P1): the slot of the device capability the
    /// object is for (`VMO_CREATE_NO_DEVICE` = none) — its frames then come from
    /// inside that device's DMA reach.
    device_slot: usize,
}

impl VmoCreateArgsTyped {
    #[inline]
    pub(super) fn decode(args: &Args) -> Result<Self, Error> {
        Ok(Self {
            slot_raw: args.get(0),
            len: args.get(1),
            flags: args.get(2),
            device_slot: args.get(3),
        })
    }
    #[inline]
    pub(super) fn check(&self) -> Result<(), Error> {
        if self.len == 0 || align_len(self.len).is_none() {
            return Err(Error::Capability(CapError::PermissionDenied));
        }
        // Deny-by-default on the flag word; and a contiguous object is a DMA
        // master's one base — without its device the kernel cannot know where
        // the block must lie. A lazy object is never contiguous (a controller
        // cannot fault); for a device it commits inside the device's reach.
        if self.flags & !(VMO_CREATE_CONTIGUOUS | VMO_CREATE_LAZY) != 0
            || (self.contiguous() && self.device_slot == VMO_CREATE_NO_DEVICE)
            || (self.lazy() && self.contiguous())
        {
            return Err(AddressSpaceError::InvalidArgs.into());
        }
        Ok(())
    }
    fn contiguous(&self) -> bool {
        self.flags & VMO_CREATE_CONTIGUOUS != 0
    }
    fn lazy(&self) -> bool {
        self.flags & VMO_CREATE_LAZY != 0
    }
    fn kind(&self) -> crate::mm::vmo::VmoKind {
        if self.contiguous() {
            crate::mm::vmo::VmoKind::Contiguous
        } else if self.lazy() {
            crate::mm::vmo::VmoKind::Lazy
        } else {
            crate::mm::vmo::VmoKind::Anon
        }
    }
}

/// `SYSCALL_DEVICE_CAP_CREATE` (30): mint a device capability from init's
/// descriptor. The kernel keeps one immutable record per register window
/// (`mm::devices`); the capability names it. Args: (desc_ptr, desc_len, slot).
pub(super) fn sys_device_cap_create(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let typed = DeviceCapCreateArgsTyped::decode(args)?;
    typed.check()?;

    // Privileged gate: require EndpointFactory with MANAGE (init-lite only).
    let factory_cap = ctx
        .tasks
        .current_caps_mut()
        .get(1)
        .map_err(|_| Error::Capability(CapError::PermissionDenied))?;
    if factory_cap.kind != CapabilityKind::EndpointFactory
        || !factory_cap.rights.contains(Rights::MANAGE)
    {
        return Err(Error::Capability(CapError::PermissionDenied));
    }

    let mut bytes = [0u8; crate::dma_reach::DEVICE_DESC_BYTES];
    ensure_user_range(ctx, typed.desc_ptr, bytes.len(), UserAccess::Read)?;
    // Through the caller's page table: a sibling thread may unmap the page since the check.
    super::user_copy::read_user(ctx, typed.desc_ptr, &mut bytes)?;
    // Deny-by-default: an unknown version or flag, a line the PLIC cannot have, a
    // malformed or overlapping DMA window — each refuses the whole device.
    // The IRQ bound is the platform's source count from the tree (RFC-0098), not the
    // tables' architectural ceiling.
    let desc = crate::dma_reach::decode_desc(&bytes, crate::hal::platform::plic_ndev())
        .map_err(|_| Error::AddressSpace(AddressSpaceError::InvalidArgs))?;
    let dev = crate::mm::devices::register(desc).map_err(|e| match e {
        // A second, different description of a described window.
        crate::dma_reach::TableError::Conflict => Error::ResourceBusy,
        crate::dma_reach::TableError::Full | crate::dma_reach::TableError::NoSuchDevice => {
            Error::Capability(CapError::NoSpace)
        }
    })?;
    let held = Held::plain(Capability {
        kind: CapabilityKind::DeviceMmio {
            base: desc.base as usize,
            len: desc.len as usize,
            irq: desc.irq,
            dma_noncoherent: desc.noncoherent,
            dev,
        },
        rights: Rights::MAP,
    })?;
    let slot = if typed.slot_raw == usize::MAX {
        ctx.tasks.current_caps_mut().allocate(held)?
    } else {
        ctx.tasks.current_caps_mut().set(typed.slot_raw, held)?;
        typed.slot_raw
    };
    Ok(slot)
}

/// Phase A (each object's lock for its step): decode + take the frames for `SYSCALL_VMO_CREATE`
/// — inside the named device's DMA reach when there is one.
/// Returns `(id, slot_raw)`; the frames are NOT zeroed yet.
pub(crate) fn vmo_create_reserve(
    ctx: &Context<'_>,
    args: &Args,
) -> Result<(crate::mm::vmo::Born, usize), Error> {
    let typed = VmoCreateArgsTyped::decode(args)?;
    typed.check()?;
    let (reach, noncoherent) = if typed.device_slot == VMO_CREATE_NO_DEVICE {
        (crate::dma_reach::DmaReach::ALL, false)
    } else {
        // The table of devices is asked with the process's lock released (a registry, RFC-0102).
        let denied = Error::Capability(CapError::PermissionDenied);
        let caller = ctx.tasks.current_pid();
        let dev = ctx.tasks.caps_of(caller).ok_or(denied)?.device(typed.device_slot)?;
        let reach = crate::mm::devices::reach(dev).ok_or(denied)?;
        (reach, crate::mm::devices::noncoherent(dev).unwrap_or(false))
    };
    let aligned = align_len(typed.len).ok_or(Error::Capability(CapError::PermissionDenied))?;
    // ADR-0118: the calling process pays for what it creates, of every kind and for a device
    // too. Its account is copied out of one hold of its lock; the charge is taken with none.
    let payer = payer(ctx.tasks.current_process());
    // Born held: the capability this call installs in phase C is the object's first, and it
    // keeps the object out of the lifetime rule's reach across the phases.
    let born = crate::mm::vmo::create(aligned, typed.kind(), &reach, payer.as_ref())
        .map_err(|err| create_error(err, payer.as_deref()))?;
    if noncoherent {
        // ADR-0092: its device reads memory, not the CPU caches — before anyone can map it.
        crate::mm::vmo::clean::set_block(born.0, crate::hal::platform::cbom_block());
    }
    Ok((born, typed.slot_raw))
}

/// A refused create keeps its cause across the ABI (ADR-0091, as ADR-0054 for maps): a length
/// no memory could back is `EINVAL`, no frame or no kernel heap for it — the object table's
/// growth included (ADR-0093) — is `ENOMEM`, the payer's limit is `EDQUOT` (ADR-0118).
pub(super) fn create_error(err: crate::mm::vmo::VmoError, payer: Option<&Account>) -> Error {
    use crate::mm::vmo::VmoError;
    match err {
        VmoError::BadLength => AddressSpaceError::InvalidArgs.into(),
        VmoError::Exhausted | VmoError::HeapExhausted => AddressSpaceError::OutOfFrames.into(),
        VmoError::OverLimit(over) => over_limit(payer, over),
        _ => Error::Capability(CapError::PermissionDenied),
    }
}

/// The account the process `process` pays its memory objects from (ADR-0118), copied out of
/// one hold of its lock; `None` for the kernel's own task, which pays nobody.
pub(super) fn payer(process: task::Pid) -> Option<Arc<Account>> {
    crate::sched::record::get(process)?.process().account()
}

/// A charge was refused (ADR-0118): `EDQUOT` to the caller, and the kernel's line — who wanted
/// how much with which limit — on the account's 1st, 2nd, 4th, 8th … refusal. The one place a
/// refusal is counted and named, for `vmo_create`, `thread_spawn` and `exec_vmo`; called with
/// no lock held. The process named is the caller's: at an exec, the spawner. `account` is the
/// payer that refused (only a payer's account refuses; with none there is nothing to count).
pub(super) fn over_limit(account: Option<&Account>, over: Over) -> Error {
    let me = TaskTable::facade().current_process_task();
    let line = account
        .and_then(|account| account.refusal(me.process_pid().as_raw(), me.service_id(), over));
    if let Some(line) = line {
        log_info!(target: "mm", "{}", line);
    }
    Error::Spawn(task::SpawnError::OverLimit)
}

/// Phase C (the process's lock): the object's first capability (its length is the object's own,
/// RFC-0102) is installed. On failure the (now zeroed) object goes back to the pool.
pub(crate) fn vmo_create_finish(
    ctx: &mut Context<'_>,
    (id, held): crate::mm::vmo::Born,
    slot_raw: usize,
) -> SysResult<usize> {
    // A refused install drops the capability — counted off before the object goes back.
    let result = if slot_raw == usize::MAX {
        ctx.tasks.current_caps_mut().allocate(held)
    } else {
        ctx.tasks.current_caps_mut().set(slot_raw, held).map(|_| slot_raw)
    };
    if result.is_err() {
        crate::mm::reclaim::orphans(&[id], "create");
    }
    result.map_err(Into::into)
}

/// `SYSCALL_VMO_CREATE`, one handler in three steps: the reserve, the zeroing with no lock
/// held (phase B), the first capability installed.
pub(super) fn sys_vmo_create(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let (born, slot_raw) = vmo_create_reserve(ctx, args)?;
    crate::mm::vmo::zero(born.0);
    vmo_create_finish(ctx, born, slot_raw)
}

/// `SYSCALL_VMO_DESTROY` (44): return a task-owned VMO's frames to the pool
/// (task #124: dead one-shot VMOs like the 4MB boot-splash backing must not
/// leak). Contract: for self-created, never-shared VMOs. The kernel refuses
/// while any OTHER capability is held to the object — a clone, a transferred
/// alias, one travelling in a message; read from the object's header (RFC-0102),
/// the sole-owner safety net — and while any address
/// space still maps it (RFC-0085, EBUSY): freeing under a live mapping would
/// hand recycled frames to the old mapper. A new object is zeroed on create,
/// so no stale data ever leaks to the next owner.
pub(super) fn sys_vmo_destroy(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let slot = args.get(0);
    let cap = ctx.tasks.current_caps_mut().get(slot)?;
    let CapabilityKind::Vmo { id, .. } = cap.kind else {
        return Err(Error::Capability(CapError::PermissionDenied));
    };
    if crate::mm::vmo::held(id) != 1 {
        return Err(Error::Capability(CapError::PermissionDenied));
    }
    if crate::mm::vmo::mapping::spaces(id) > 0 {
        return Err(Error::ResourceBusy);
    }
    let _ = ctx.tasks.current_caps_mut().take(slot)?;
    // `destroy` reads both counts again in the hold that takes the object: a mapping begun
    // since the look above is EBUSY too (the capability is gone with it either way — the
    // object then dies at its last unmap). A sibling thread's call that held the object
    // meanwhile (`Held`) lets it go at its own end, and a judge that took it first
    // (`NoSuchObject`) did this call's work: the caller's object is gone or going.
    use crate::mm::vmo::VmoError;
    match crate::mm::vmo::destroy(id) {
        Ok(_) | Err(VmoError::Held | VmoError::NoSuchObject) => Ok(0),
        Err(VmoError::Mapped) => Err(Error::ResourceBusy),
        Err(_) => Err(Error::Capability(CapError::PermissionDenied)),
    }
}

pub(super) use crate::mm::USER_VADDR_LIMIT;

pub(super) fn align_len(len: usize) -> Option<usize> {
    if len == 0 {
        Some(0)
    } else {
        len.checked_add(PAGE_SIZE - 1).map(|value| value & !(PAGE_SIZE - 1))
    }
}

pub(super) fn ensure_user_slice(ptr: usize, len: usize) -> Result<(), Error> {
    if len == 0 {
        return Ok(());
    }

    // Host tests run the kernel logic in-process; pointers won't fall under the Sv39 user VA range.
    // For tests, accept any non-overflowing slice address and rely on Rust/host memory safety.
    #[cfg(test)]
    {
        let _last = ptr.checked_add(len - 1).ok_or(AddressSpaceError::InvalidArgs)?;
        return Ok(());
    }

    // Non-test (real kernel): enforce Sv39 user VA range and reject null pointers.
    #[cfg(not(test))]
    {
        if ptr == 0 {
            return Err(AddressSpaceError::InvalidArgs.into());
        }
        if ptr >= USER_VADDR_LIMIT {
            return Err(AddressSpaceError::InvalidArgs.into());
        }
        let last = ptr.checked_add(len - 1).ok_or(AddressSpaceError::InvalidArgs)?;
        if last >= USER_VADDR_LIMIT {
            return Err(AddressSpaceError::InvalidArgs.into());
        }
        Ok(())
    }
}

/// What a syscall does to user memory: the kernel reads it (`Read`) or writes it (`Write`).
pub(super) use crate::lazy::Access as UserAccess;

/// The kernel touches user memory only through this check (ADR-0077): the range lies in the
/// user half and every page of it is mapped with `access`'s right in the caller's own space — a
/// lazy page committed and mapped first. Anything else is `EFAULT` (no frame left: `ENOMEM`),
/// never a kernel page fault on a pointer the caller chose.
pub(super) fn ensure_user_range(
    ctx: &mut Context<'_>,
    ptr: usize,
    len: usize,
    access: UserAccess,
) -> Result<(), Error> {
    ensure_user_slice(ptr, len)?;
    if len == 0 {
        return Ok(());
    }
    let handle =
        ctx.tasks.current_task().address_space().ok_or(AddressSpaceError::InvalidHandle)?;
    crate::mm::populate::fill_range(ctx.address_spaces, handle, ptr, len, access).map_err(|e| {
        match e {
            crate::mm::populate::FillError::Exhausted => AddressSpaceError::OutOfFrames.into(),
            crate::mm::populate::FillError::Violation(_)
            | crate::mm::populate::FillError::Damaged => AddressSpaceError::BadUserMemory.into(),
            // ADR-0088: the syscall entry parks the caller; the syscall re-executes once it is back.
            crate::mm::populate::FillError::PageIn { token, slot } => Error::PageIn { token, slot },
        }
    })
}

/// A lazy object's span refused: a swapped page parks the caller (ADR-0088), anything else is
/// the caller's to name (`other`).
pub(super) fn span_error(err: crate::mm::vmo::VmoError, other: Error) -> Error {
    match err {
        crate::mm::vmo::VmoError::Swapped { token, slot } => Error::PageIn { token, slot },
        _ => other,
    }
}
