// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Memory syscalls — address spaces, VMOs, page flags, MMIO mapping, cap queries
//! (Mechanical split out of the former lib.rs monolith — ADR-0051 hygiene
//! pass; behavior and syscall IDs unchanged.)

#[cfg(nexus_env = "os")]
use super::*;
// `as_create`/`as_map` (9/10) are RETIRED (ADR-0091): a process's space comes from `exec_vmo`
// only, and a task maps into its own space only (`vm_map`). The call that answered the
// caller's own space as a raw handle (49) went with the spawn that took one (RFC-0124 §4).

// ——— VMO userland wrappers (OS build) ———

/// `vmo_create` arg 3: the object is for no device.
#[cfg(nexus_env = "os")]
const VMO_NO_DEVICE: usize = usize::MAX;

/// Creates a new anonymous VMO of `len` bytes (page-backed: a list of
/// physically contiguous runs, no single physical base) and returns a handle.
#[cfg(nexus_env = "os")]
pub fn vmo_create(_len: usize) -> Result<Handle> {
    vmo_create_kind(_len, 0, VMO_NO_DEVICE)
}

/// RFC-0098 C4 (TASK-0246 P1): like [`vmo_create`], but the object is FOR the device
/// behind the capability in `device` — its frames come from inside that device's DMA
/// reach, so every run has a bus address for it ([`vmo_runs`]). Memory a device
/// reads through a scatter-gather list.
#[cfg(nexus_env = "os")]
pub fn vmo_create_for(device: Cap, len: usize) -> Result<Handle> {
    vmo_create_kind(len, 0, device as usize)
}

/// RFC-0098 C4: an object for `device` that is ONE physically contiguous block —
/// the kind for memory a device addresses by one base (virtio queues, command and
/// response pools, request buffers); its bus address is [`vmo_dma_base`]. The
/// kernel refuses it without a device capability (TASK-0246 P1).
#[cfg(nexus_env = "os")]
pub fn vmo_create_contiguous(device: Cap, len: usize) -> Result<Handle> {
    vmo_create_kind(len, 1, device as usize)
}

/// `vmo_create`'s flag word: the object's pages are committed on first touch (ADR-0077).
pub const VMO_CREATE_LAZY: usize = 2;

/// ADR-0077 (TASK-0333 6b-1): an object whose pages are committed on first touch — no frame at
/// create; a page takes one zeroed frame the first time a mapping, a `vmo_write` or the kernel
/// touches it, and a reserved range costs nothing until then. For no device.
#[cfg(nexus_env = "os")]
pub fn vmo_create_lazy(len: usize) -> Result<Handle> {
    vmo_create_kind(len, VMO_CREATE_LAZY, VMO_NO_DEVICE)
}

/// ADR-0078 (TASK-0333 6b-2b): a lazy object FOR the device behind `device` — each page committed
/// inside that device's DMA reach when first touched, or when the device is told it: a device
/// cannot fault, so [`vmo_runs`] commits the range it names first (at most 64 pages a call).
#[cfg(nexus_env = "os")]
pub fn vmo_create_for_lazy(device: Cap, len: usize) -> Result<Handle> {
    vmo_create_kind(len, VMO_CREATE_LAZY, device as usize)
}

#[cfg(nexus_env = "os")]
fn vmo_create_kind(len: usize, kind: usize, device: usize) -> Result<Handle> {
    vmo_create_raw(len, kind, device).map_err(|_| IpcError::Unsupported)
}

/// `vmo_create` with the kernel's own error: `OverLimit` (ADR-0118: the caller's process is
/// at its memory limit), `OutOfMemory` (the pool or the kernel heap), `InvalidArgument`.
#[cfg(nexus_env = "os")]
fn vmo_create_raw(_len: usize, _kind: usize, _device: usize) -> SysResult<Handle> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_VMO_CREATE: usize = 5;
        // SAFETY: a syscall with integer arguments; the kernel checks every one.
        let raw = unsafe { ecall4(SYSCALL_VMO_CREATE, usize::MAX, _len, _kind, _device) };
        decode_syscall(raw).map(|slot| slot as Handle)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(AbiError::Unsupported)
    }
}

/// Anonymous memory for the caller (ADR-0118 D7): `len` bytes — a non-zero multiple of 4096,
/// else `InvalidArgument` — at a kernel-chosen address, readable and writable, zero, each page
/// committed when it is first touched. The caller's process pays for the whole length from
/// this call to [`anon_unmap`]: `OverLimit` at its memory limit, `OutOfMemory` when the pool
/// or the address window cannot hold it. One lazy object, mapped, its capability closed — the
/// mapping alone keeps it alive. On any failure after the create the capability is closed
/// before the error leaves (the object dies there and the charge is back); on success none is
/// left either.
#[cfg(nexus_env = "os")]
pub fn anon_map(len: usize) -> SysResult<usize> {
    if len == 0 || !len.is_multiple_of(4096) {
        return Err(AbiError::InvalidArgument);
    }
    let object = vmo_create_raw(len, VMO_CREATE_LAZY, VMO_NO_DEVICE)?;
    let mapped = vm_map(object, 0, len, page_flags::READ | page_flags::WRITE);
    // Closed on both paths. A close the kernel refuses leaves a capability and its charge
    // behind: the range is given back and the caller hears the refusal.
    match (mapped, crate::cap_close(object)) {
        (Ok(va), Ok(())) => Ok(va),
        (Ok(va), Err(err)) => {
            let _ = vm_unmap(va, len);
            Err(err)
        }
        (Err(err), _) => Err(err),
    }
}

/// Gives back a range [`anon_map`] answered — the whole range, as `vm_unmap`: the object dies
/// at this, its last, unmap and the charge goes back. A second unmap is `NotFound`.
#[cfg(nexus_env = "os")]
pub fn anon_unmap(va: usize, len: usize) -> SysResult<()> {
    vm_unmap(va, len)
}

/// Writes `bytes` into the VMO starting at `offset` bytes from the base.
#[cfg(nexus_env = "os")]
pub fn vmo_write(_handle: Handle, _offset: usize, _bytes: &[u8]) -> Result<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    unsafe {
        const SYSCALL_VMO_WRITE: usize = 6;
        let len = _bytes.len();
        let ptr = _bytes.as_ptr() as usize;
        let raw = ecall4(SYSCALL_VMO_WRITE, _handle as usize, _offset, ptr, len);
        match decode_syscall(raw) {
            Ok(_) => Ok(()),
            Err(_) => Err(IpcError::Unsupported),
        }
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(IpcError::Unsupported)
    }
}

/// Reads bytes out of the VMO starting at `offset` into `buf` — the mirror of
/// [`vmo_write`] (syscall 47). The ADR-0042 compositor damage-blit is the
/// first consumer: windowd reads app-surface pixels through this (userspace
/// has no VMO mapping path).
#[cfg(nexus_env = "os")]
pub fn vmo_read(_handle: Handle, _offset: usize, _buf: &mut [u8]) -> Result<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    unsafe {
        const SYSCALL_VMO_READ: usize = 47;
        let len = _buf.len();
        let ptr = _buf.as_mut_ptr() as usize;
        let raw = ecall4(SYSCALL_VMO_READ, _handle as usize, _offset, ptr, len);
        match decode_syscall(raw) {
            Ok(_) => Ok(()),
            Err(_) => Err(IpcError::Unsupported),
        }
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(IpcError::Unsupported)
    }
}

/// Page-table leaf flags for user mappings (Sv39).
///
/// These constants match `source/kernel/neuron/src/mm/page_table.rs` `PageFlags` bits.
#[cfg(nexus_env = "os")]
pub mod page_flags {
    /// Entry is valid.
    pub const VALID: u32 = 1 << 0;
    /// Readable.
    pub const READ: u32 = 1 << 1;
    /// Writable.
    pub const WRITE: u32 = 1 << 2;
    /// Executable.
    pub const EXECUTE: u32 = 1 << 3;
    /// User accessible.
    pub const USER: u32 = 1 << 4;
}

/// RFC-0085: maps a whole VMO range at a KERNEL-CHOSEN virtual address and
/// returns that address. The kernel allocates inside its managed user window
/// (first-fit, superpage-phase-aware for ≥2 MiB ranges); userspace never
/// invents the address. `offset`/`len` are byte values, page-aligned;
/// `flags` uses `page_flags::*` bits (EXECUTE is refused).
#[cfg(nexus_env = "os")]
pub fn vm_map(_handle: Handle, _offset: usize, _len: usize, _flags: u32) -> SysResult<usize> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_VM_MAP: usize = 53;
        let raw =
            unsafe { ecall4(SYSCALL_VM_MAP, _handle as usize, _offset, _len, _flags as usize) };
        decode_syscall(raw)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (_handle, _offset, _len, _flags);
        Err(AbiError::Unsupported)
    }
}

/// RFC-0085: unmaps ONE exact region previously returned by [`vm_map`] /
/// [`mmio_map_auto`] — whole region only (no splitting in v1). Errors keep
/// their identity: `NotFound` (nothing there), `InvalidArgument` (length
/// mismatch), `CapabilityDenied` (kernel-placed Fixed region).
#[cfg(nexus_env = "os")]
pub fn vm_unmap(_va: usize, _len: usize) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_VM_UNMAP: usize = 54;
        let raw = unsafe { ecall2(SYSCALL_VM_UNMAP, _va, _len) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (_va, _len);
        Err(AbiError::Unsupported)
    }
}

/// RFC-0085: maps a device-MMIO window at a KERNEL-CHOSEN virtual address
/// and returns it. Security floor: USER|RW, never EXEC. Idempotency by
/// abolition: a caller that never chooses an address cannot collide.
#[cfg(nexus_env = "os")]
pub fn mmio_map_auto(_handle: Handle, _offset: usize, _len: usize) -> SysResult<usize> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_MMIO_MAP_AUTO: usize = 55;
        let raw = unsafe { ecall3(SYSCALL_MMIO_MAP_AUTO, _handle as usize, _offset, _len) };
        decode_syscall(raw)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (_handle, _offset, _len);
        Err(AbiError::Unsupported)
    }
}

/// Information about an address-bearing capability (VMO or device MMIO window).
#[cfg(nexus_env = "os")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapQuery {
    /// 1 = VMO, 2 = DeviceMmio, 3 = read-only VMO alias.
    pub kind_tag: u32,
    /// DeviceMmio: the device's PLIC line from the device tree's `interrupts`
    /// (0 = none) — the one place a driver learns its interrupt (RFC-0098 C3).
    /// 0 for every other kind.
    pub irq: u32,
    /// DeviceMmio: the physical base of the register window. 0 for a VMO — a
    /// VMO's physical runs leave the kernel only through [`vmo_runs`] /
    /// [`vmo_dma_base`] (RFC-0098 C4, TASK-0286 P4a).
    pub base: u64,
    /// Length in bytes of the capability's window.
    pub len: u64,
    /// DeviceMmio: bit 0 ([`CAP_FLAG_DMA_NONCOHERENT`]) = the device does not snoop
    /// the CPU caches — init read it from the tree like the line (RFC-0098 C4).
    pub flags: u32,
    /// DeviceMmio: the harts' Zicbom cache-block size in bytes, 0 = no Zicbom —
    /// what a driver of a non-coherent device maintains in ([`DmaCoherence`]).
    pub cache_block: u32,
}

/// The memory record `mm_stats` answers (RFC-0098 C4, TASK-0286 P5): the frame
/// pool, the objects, and the caller's own residency — nothing about another task.
/// Layout = the kernel's `accounting` wire form (version, field count, 64-bit fields).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MmStats {
    /// Layout version (`MM_STATS_VERSION`).
    pub version: u32,
    /// 64-bit fields that follow.
    pub fields: u32,
    /// Memory banks the tree named.
    pub banks: u64,
    /// Frames handed to the pool.
    pub total: u64,
    /// Frames free now.
    pub free: u64,
    /// Frames the tree reserved.
    pub reserved: u64,
    /// Frames the kernel excluded (its image, the tree).
    pub excluded: u64,
    /// Blocks allocated since boot.
    pub allocs: u64,
    /// Blocks returned since boot.
    pub frees: u64,
    /// Requests the pool could not satisfy at all.
    pub exhausted: u64,
    /// Frames holding page tables.
    pub pt_frames: u64,
    /// Live VMOs.
    pub vmos: u64,
    /// Bytes they hold.
    pub vmo_bytes: u64,
    /// Bytes held by contiguous (DMA) VMOs.
    pub dma_bytes: u64,
    /// The caller's resident bytes.
    pub own_rss_bytes: u64,
    /// The part of those that is contiguous-DMA memory.
    pub own_dma_bytes: u64,
    /// Live kernel endpoints (TASK-0333 6a: the objects that die with their last capability).
    pub endpoints: u64,
    /// Live kernel timers.
    pub timers: u64,
    /// Live waitsets.
    pub waitsets: u64,
    /// Live fences.
    pub fences: u64,
    /// Bytes the VMOs hold in frames (v3, ADR-0077): an eager object's length, a lazy one's
    /// committed pages — `vmo_bytes` is what they span.
    pub vmo_committed: u64,
    /// The caller's reserved bytes (v3): regions over lazy objects not yet touched.
    pub own_reserved_bytes: u64,
    /// The part of the caller's resident bytes over objects another space maps too (v4,
    /// ADR-0085): a shared image's text, a shared atlas. Private = `own_rss_bytes` minus this.
    pub own_shared_bytes: u64,
    /// The caller's resident bytes over purgeable objects (v4, RFC-0100 §4).
    pub own_purgeable_bytes: u64,
    /// The pressure level now (v4): `MEM_PRESSURE_NORMAL` … `MEM_PRESSURE_EMERGENCY`.
    pub pressure_level: u64,
    /// Free frames at or below which the level is `warn` (v4).
    pub watermark_warn: u64,
    /// … `critical`.
    pub watermark_critical: u64,
    /// … `emergency`.
    pub watermark_emergency: u64,
    /// Purgeable pages dropped since boot (v4).
    pub purged_pages: u64,
    /// Pages held compressed now, as records in their objects' stores (v5, ADR-0087).
    pub squeezed_pages: u64,
    /// Bytes the records occupy (whole 64-byte slots, v5).
    pub store_bytes: u64,
    /// Frames the stores hold (v5).
    pub store_frames: u64,
    /// Squeezed pages brought back since boot (v5).
    pub inflated_pages: u64,
    /// Pages swapped now: their sealed records on the pager's disk (v6, ADR-0088).
    pub swapped_pages: u64,
    /// Swapped pages brought back since boot (v6).
    pub page_ins: u64,
    /// Threads parked on a swapped page since boot — a fault or a syscall (v6).
    pub parked_faults: u64,
    /// 1 when the boot has its swap key (the RNG service seeded it), 0 when swap is off (v6).
    pub swap_key: u64,
    /// Address spaces alive now (v7): a storm of exits brings it back to where it began.
    pub spaces: u64,
    /// Tasks born and not yet released — live, dying, or a zombie nobody has reaped (v7).
    pub tasks: u64,
    /// The bytes of the memory objects the caller's process pays for (v8, ADR-0118).
    pub own_charged_bytes: u64,
    /// The limit of that charge (v8); `u64::MAX`: none.
    pub own_limit_bytes: u64,
}

// The pressure levels, the kernel's frame and its decoder, and the purgeable lock/unlock live
// in `syscall/pressure.rs` (split by the structure gate); re-exported here so
// `nexus_abi::syscall::memory::…` and the crate-root glob keep resolving unchanged.
pub use super::pressure::{
    decode_memory_pressure, mem_pressure_name, MEM_PRESSURE_CRITICAL, MEM_PRESSURE_EMERGENCY,
    MEM_PRESSURE_NORMAL, MEM_PRESSURE_WARN, OP_MEMORY_PRESSURE,
};
#[cfg(nexus_env = "os")]
pub use super::pressure::{vmo_lock_purgeable, vmo_unlock_purgeable};

impl MmStats {
    /// The kernel objects a task's exit must give back, as one number (`endpoints + timers +
    /// waitsets + fences`) — what a loop of exits proves flat (`SELFTEST: rss loop ok (…
    /// kobjects=0)`).
    pub fn kernel_objects(&self) -> u64 {
        self.endpoints + self.timers + self.waitsets + self.fences
    }
}

/// The record layout this ABI speaks (v4: shared/purgeable bytes, the pressure level and its
/// watermarks, the purged pages — ADR-0085; v5: the pages held compressed, their stores' bytes
/// and frames, the pages brought back — ADR-0087; v6: the swapped pages, the page-ins, the
/// parked threads, the swap key's presence — ADR-0088; v7: the address spaces alive and the
/// tasks not yet released — TASK-0330 P10; v8: the caller's charge and its limit — ADR-0118).
pub const MM_STATS_VERSION: u32 = 8;
/// 64-bit fields after the 8-byte header.
pub const MM_STATS_FIELDS: u32 = 39;
const _: () = assert!(core::mem::size_of::<MmStats>() == 8 + MM_STATS_FIELDS as usize * 8);

/// Frame size of the pool (`MmStats::total` / `free` count these).
pub const FRAME_BYTES: u64 = 4096;

/// The memory record (syscall 61); refused unless the kernel speaks this layout.
#[cfg(nexus_env = "os")]
pub fn mm_stats() -> SysResult<MmStats> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_MM_STATS: usize = 61;
        let mut stats = MmStats::default();
        let len = core::mem::size_of::<MmStats>();
        // SAFETY: `stats` is a live, writable `repr(C)` record of `len` bytes.
        let raw = unsafe { ecall2(SYSCALL_MM_STATS, (&mut stats as *mut MmStats) as usize, len) };
        decode_syscall(raw)?;
        if stats.version != MM_STATS_VERSION || stats.fields != MM_STATS_FIELDS {
            return Err(AbiError::Unsupported);
        }
        Ok(stats)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        Err(AbiError::Unsupported)
    }
}

/// Queries a capability slot and writes the result into `out`.
#[cfg(nexus_env = "os")]
pub fn cap_query(_cap: Cap, _out: &mut CapQuery) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_CAP_QUERY: usize = 28;
        let out_ptr = (_out as *mut CapQuery) as usize;
        let raw = unsafe { ecall2(SYSCALL_CAP_QUERY, _cap as usize, out_ptr) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (_cap, _out);
        Err(AbiError::Unsupported)
    }
}

/// The PLIC line a device capability carries (RFC-0098 C3: init took it from the
/// node's `interrupts`); 0 when the slot is not a device or lists no line.
#[cfg(nexus_env = "os")]
#[must_use]
pub fn device_irq(slot: Cap) -> u32 {
    let mut info = CapQuery::default();
    match cap_query(slot, &mut info) {
        Ok(()) if info.kind_tag == 2 => info.irq,
        _ => 0,
    }
}

/// Creates a DeviceMmio capability in the caller's cap table (init-only) from the
/// device's descriptor — register window, PLIC line (0 = none), coherence and DMA
/// reach, all from the device tree's node and the buses above it (RFC-0098 C3/C4).
/// The kernel keeps one record per register window: describing a window again
/// identically names the same record; differently is refused.
///
/// If `slot_raw` is `usize::MAX`, the kernel allocates a fresh slot; otherwise, the cap is placed
/// into the requested slot (must be empty).
#[cfg(nexus_env = "os")]
pub fn device_mmio_cap_create(_desc: &DeviceDesc, _slot_raw: usize) -> SysResult<Cap> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_DEVICE_CAP_CREATE: usize = 30;
        let ptr = (_desc as *const DeviceDesc) as usize;
        let len = core::mem::size_of::<DeviceDesc>();
        // SAFETY: `_desc` is a live `repr(C)` descriptor of `len` bytes the kernel
        // only reads.
        let raw = unsafe { ecall3(SYSCALL_DEVICE_CAP_CREATE, ptr, len, _slot_raw) };
        decode_syscall(raw).map(|slot| slot as Cap)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (_desc, _slot_raw);
        Err(AbiError::Unsupported)
    }
}

/// Releases a sole-owned VMO back to the kernel arena (task #124).
///
/// For self-created, never-shared one-shot VMOs (staging buffers, the boot-splash
/// backing). The kernel refuses while any other capability in the system still
/// references the range. The caller must not touch the memory afterwards —
/// including through mappings it made with `vm_map`.
#[cfg(nexus_env = "os")]
pub fn vmo_destroy(handle: Handle) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_VMO_DESTROY: usize = 46;
        let raw = unsafe { ecall1(SYSCALL_VMO_DESTROY, handle as usize) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = handle;
        Err(AbiError::Unsupported)
    }
}

/// RFC-0080: derives a READ-ONLY alias of the VMO in `slot` and returns its
/// new cap slot. Holders of the alias can only map it read-only (WRITE|EXECUTE
/// are stripped by the kernel) and cannot `vmo_write` it — used to share the
/// glyph atlas so no app-host can corrupt the pages the others read.
#[cfg(nexus_env = "os")]
pub fn vmo_share_readonly(slot: Handle) -> SysResult<Handle> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_VMO_SHARE_RO: usize = 51;
        let raw = unsafe { ecall1(SYSCALL_VMO_SHARE_RO, slot as usize) };
        decode_syscall(raw).map(|s| s as Handle)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = slot;
        Err(AbiError::Unsupported)
    }
}

/// ADR-0080: seals the VMO in `slot` (syscall 64) — one way; the object then has no writer for
/// the rest of its life (`vmo_write`, a writable `vm_map` and `vmo_runs` are refused) and is
/// what [`crate::exec_vmo`] makes a process from. Refused while any space maps it writably,
/// for a lazy object, and for one a device was told the runs of.
#[cfg(nexus_env = "os")]
pub fn vmo_seal(slot: Handle) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_VMO_SEAL: usize = 64;
        let raw = unsafe { ecall1(SYSCALL_VMO_SEAL, slot as usize) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = slot;
        Err(AbiError::Unsupported)
    }
}

/// ADR-0092 (syscall 74): cleans the CPU caches over `[offset, offset + len)` of the VMO in
/// `slot`, which the caller may write, so the non-coherent device the object was made for (the
/// board's GPU) reads what the caller wrote. A no-op for a coherent device's object (every
/// QEMU device). `PermissionDenied` for a read-only alias or a sealed object, `InvalidArgument`
/// past the capability's end. Call it over the rows a frame drew, before presenting them.
#[cfg(nexus_env = "os")]
pub fn vmo_clean(slot: Handle, offset: usize, len: usize) -> SysResult<()> {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        const SYSCALL_VMO_CLEAN: usize = 74;
        // SAFETY: plain register arguments; the kernel checks the slot and the range.
        let raw = unsafe { ecall3(SYSCALL_VMO_CLEAN, slot as usize, offset, len) };
        decode_syscall(raw).map(|_| ())
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        let _ = (slot, offset, len);
        Err(AbiError::Unsupported)
    }
}

/// A sealed image from `bytes` (ADR-0080): a fresh anonymous object of the page-rounded length,
/// the bytes written in bounded chunks, sealed. The handle is what [`crate::exec_vmo`] takes —
/// keep it for every later spawn of the same image (the frames are shared by all of them); it
/// dies with its last capability.
#[cfg(nexus_env = "os")]
pub fn sealed_image(bytes: &[u8]) -> SysResult<Handle> {
    const CHUNK: usize = 64 * 1024;
    const PAGE: usize = 4096;
    if bytes.is_empty() {
        return Err(AbiError::InvalidArgument);
    }
    let len = bytes.len().div_ceil(PAGE) * PAGE;
    let vmo = vmo_create(len).map_err(|_| AbiError::Unsupported)?;
    let mut off = 0usize;
    while off < bytes.len() {
        let end = core::cmp::min(off + CHUNK, bytes.len());
        if vmo_write(vmo, off, &bytes[off..end]).is_err() {
            let _ = crate::cap_close(vmo);
            return Err(AbiError::Unsupported);
        }
        off = end;
    }
    if let Err(err) = vmo_seal(vmo) {
        let _ = crate::cap_close(vmo);
        return Err(err);
    }
    Ok(vmo)
}

/// One process from `bytes`, for a probe spawned once (ADR-0080): the image sealed, the
/// process made Suspended, the caller's capability to the image closed (the object lives on
/// mapped in the child and dies with it). A service that spawns the same image again keeps
/// [`sealed_image`]'s handle instead.
#[cfg(nexus_env = "os")]
pub fn exec_image_once(
    bytes: &[u8],
    stack_pages: usize,
    global_pointer: u64,
    service_name: &str,
) -> SysResult<super::types::Pid> {
    let image = sealed_image(bytes)?;
    // A probe is its spawner's to wait for, never to kill (ADR-0082: not killable), with an
    // account of its own and no limit — or its limited spawner's (ADR-0118).
    let birth = Birth::service();
    let spawned = super::task::exec_vmo(image, stack_pages, global_pointer, service_name, birth);
    let _ = crate::cap_close(image);
    spawned
}
