// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RFC-0085 vm_map/vm_unmap EXECUTOR — turns the pure `va_space`
//! decisions (hole choice, superpage plan, region record) into page-table
//! edits. Owns two ordering invariants: RECORD-THEN-MAP (a mapping that
//! cannot be recorded is refused, and a mid-plan failure rolls back to
//! nothing — never a half-mapped zombie) and CLEAR-SHOOTDOWN-FORGET (a
//! region leaves the record only after its PTEs are gone from every hart's
//! TLB). The syscall shell (`syscall/api/vm_map.rs`) feeds it
//! capability-derived facts; policy stays host-proven in `va_space`.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional (RFC-0085 Phase 3)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: policy host-proven in `va_space_tests`; executor proven in
//! QEMU by `KSELFTEST: vm map ok / vm unmap ok / vm map reject ok` and the
//! selftest-client userspace roundtrip probe
//! ADR: docs/adr/0054-map-errors-keep-their-identity-across-the-abi.md

use super::address_space::{AddressSpace, AddressSpaceManager};
use super::page_table::{MapError, PageFlags, PAGE_SIZE};
use super::space_regions::{self, RecordError};
use super::vmo::mapping::MapRefusal;
use crate::va_space::{superpage_plan, RegionKind, VaError, VaRegion, SUPERPAGE};

/// Executor failure: either the policy refused (errno keeps VaError identity
/// per ADR-0054) or the page table did (impossible for a kernel-chosen hole
/// unless the table diverged — surfaced, never swallowed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmOpError {
    Va(VaError),
    Map(MapError),
    /// The memory object refused this mapper (`vmo::mapping`): gone, sealed against a writer,
    /// or unlocked for purging.
    Object(MapRefusal),
}

impl From<RecordError> for VmOpError {
    fn from(value: RecordError) -> Self {
        match value {
            RecordError::Va(err) => Self::Va(err),
            RecordError::Object(refusal) => Self::Object(refusal),
        }
    }
}

/// Maps `[pa, pa+len)` at a kernel-chosen VA inside this space's managed
/// window and returns that VA. `flags` must already carry the caller's
/// security floor; ≥2 MiB requests get a pa-phase-congruent VA so interior
/// spans promote to 2 MiB leaves.
pub fn map_range(
    space: &mut AddressSpace,
    pa: usize,
    len: usize,
    flags: PageFlags,
    kind: RegionKind,
    vmo: u32,
) -> Result<usize, VmOpError> {
    map_runs(space, &[(pa, len)], flags, kind, vmo, 0)
}

/// Map physically contiguous runs `(pa, len)` back to back at ONE
/// kernel-chosen va (TASK-0286 P3a: a page-backed VMO is its runs). The va
/// is chosen so the first run keeps its 2 MiB phase; later runs of a
/// largest-first object are superpage-aligned by construction, so every
/// eligible run promotes. One region records the whole span, from the object's byte `offset`.
pub fn map_runs(
    space: &mut AddressSpace,
    runs: &[(usize, usize)],
    flags: PageFlags,
    kind: RegionKind,
    vmo: u32,
    offset: usize,
) -> Result<usize, VmOpError> {
    let Some(&(pa, _)) = runs.first() else { return Err(VmOpError::Va(VaError::BadInput)) };
    let mut len = 0usize;
    for &(run_pa, run_len) in runs {
        if run_len == 0 || run_len % PAGE_SIZE != 0 || run_pa % PAGE_SIZE != 0 {
            return Err(VmOpError::Va(VaError::BadInput));
        }
        len = len.checked_add(run_len).ok_or(VmOpError::Va(VaError::BadInput))?;
    }
    let (align, phase) =
        if len >= SUPERPAGE { (SUPERPAGE, pa & (SUPERPAGE - 1)) } else { (PAGE_SIZE, 0) };
    let Some(va) = space.va_space().find_hole(len, align, phase) else {
        log_error!(
            target: "vm",
            "VM-MAP-FAIL reason=window-exhausted want=0x{:x} free_max=0x{:x} regions={}",
            len,
            space.va_space().largest_free_hole(),
            space.va_space().region_count()
        );
        return Err(VmOpError::Va(VaError::WindowExhausted));
    };
    // RECORD-THEN-MAP: reserve the bookkeeping slot before touching the page
    // table, so "mapped but unrecorded" cannot exist even across a failure.
    let (lazy, going) = (false, false);
    let region = VaRegion { va, len, pa, flags: flags.bits(), kind, vmo, offset, lazy, going };
    space_regions::record(space, region).map_err(|err| {
        if err == RecordError::Va(VaError::TableFull) {
            log_error!(
                target: "vm",
                "VM-MAP-FAIL reason=table-full regions={} peak={}",
                space.va_space().region_count(),
                space.va_space().peak_regions()
            );
        }
        VmOpError::from(err)
    })?;
    let mut mapped_end = va;
    let mut at = va;
    let planned = runs.iter().try_for_each(|&(run_pa, run_len)| {
        let r = execute_plan(space, at, run_pa, run_len, flags, &mut mapped_end);
        at += run_len;
        r
    });
    if let Err(err) = planned {
        rollback(space, va, mapped_end);
        let _ = space_regions::forget(space, va, len);
        log_error!(
            target: "vm",
            "VM-MAP-FAIL reason=pte va=0x{:x} mapped_to=0x{:x} err={:?}",
            va,
            mapped_end,
            err
        );
        return Err(VmOpError::Map(err));
    }
    fence_asid(space.asid());
    Ok(va)
}

/// Maps `len` bytes of the lazy object `vmo` from its byte `offset` at a kernel-chosen va
/// (ADR-0077): the region is recorded and no PTE is written — each page is committed and mapped
/// by the first touch (`mm::populate`). 4 KiB pages only: no superpage phase to keep.
pub fn map_lazy(
    space: &mut AddressSpace,
    len: usize,
    flags: PageFlags,
    kind: RegionKind,
    vmo: u32,
    offset: usize,
) -> Result<usize, VmOpError> {
    if len == 0 || len % PAGE_SIZE != 0 || offset % PAGE_SIZE != 0 || vmo == 0 {
        return Err(VmOpError::Va(VaError::BadInput));
    }
    let va = space
        .va_space()
        .find_hole(len, PAGE_SIZE, 0)
        .ok_or(VmOpError::Va(VaError::WindowExhausted))?;
    let (pa, lazy, going) = (0, true, false);
    let region = VaRegion { va, len, pa, flags: flags.bits(), kind, vmo, offset, lazy, going };
    space_regions::record(space, region)?;
    Ok(va)
}

/// `sfence.vma` for one address space after its PTEs changed — invalid→valid included:
/// RISC-V lets the walker cache a miss, so the next access could fault on a page that is
/// mapped (Linux's `update_mmu_cache` fences for the same reason). QEMU never caches a
/// miss and hid every missing fence; the board's first store into a freshly mapped DMA
/// table page-faulted (TASK-0260B P3). Harmless for a space this hart is not running.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub(crate) fn fence_asid(asid: crate::types::Asid) {
    let raw = asid.as_raw() as usize;
    // SAFETY: a TLB fence scoped to one ASID; no memory or register side effects.
    unsafe {
        core::arch::asm!("sfence.vma x0, {0}", in(reg) raw, options(nostack, preserves_flags));
    }
}

#[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
pub(crate) fn fence_asid(_asid: crate::types::Asid) {}

/// Phase A of an unmap: validate `(va, len)` and clear its PTEs; each
/// intermediate table that emptied is unlinked and retired with the region.
/// The region STAYS recorded and the retired tables stay allocated — neither
/// its va nor a table page may be reused before the TLB shootdown lands
/// (CLEAR-SHOOTDOWN-FORGET). The syscall shell runs the shootdown with the
/// BKL DROPPED (phased like VMO_CREATE; a BKL-held shootdown wait tripped the
/// 10ms `bkl budget ok` gate at SMP≥2), then calls [`forget_range`].
pub fn clear_range(space: &mut AddressSpace, va: usize, len: usize) -> Result<(), VmOpError> {
    let mut clear = Clear::begin(space, va, len)?;
    while !clear.step(space) {}
    Ok(())
}

/// The clear of one region, in steps short enough to hold the space for (TASK-0330 P10: an 8 MiB
/// surface's 2048 leaves took 210-408 us in one hold). From `begin` on the region is `going`: no
/// fault fills it, no second unmap takes it, so the space may be free between two steps.
struct Clear {
    region: (usize, usize),
    /// The next leaf to clear; past the region's end: the spans' tables.
    cursor: usize,
    /// The next 2 MiB span whose emptied tables are retired.
    span: usize,
}

impl Clear {
    /// Leaves one step clears.
    const LEAVES: usize = 256;
    /// 2 MiB spans one step looks at for emptied tables.
    const SPANS: usize = 8;

    fn begin(space: &mut AddressSpace, va: usize, len: usize) -> Result<Self, VmOpError> {
        let region = space_regions::begin_unmap(space, va, len).map_err(VmOpError::Va)?;
        Ok(Self {
            region: (region.va, region.len),
            cursor: region.va,
            span: region.va & !(SUPERPAGE - 1),
        })
    }

    /// One step with the space held; whether the clear is done.
    fn step(&mut self, space: &mut AddressSpace) -> bool {
        let end = self.region.0 + self.region.1;
        if self.cursor < end {
            for _ in 0..Self::LEAVES {
                if self.cursor >= end {
                    break;
                }
                // A hole inside a tracked region means record/table divergence —
                // constructively impossible for executor-created regions. Step a
                // page and keep clearing rather than leaving live PTEs behind.
                self.cursor += space.page_table_mut().unmap_leaf(self.cursor).unwrap_or(PAGE_SIZE);
            }
            return false;
        }
        // The tables the clear emptied (a level-0 table per 2 MiB span the region
        // touched, the level-1 table above when nothing is left under it): left
        // linked, a later superpage over the span was refused as `Overlap`.
        for _ in 0..Self::SPANS {
            if self.span >= end {
                return true;
            }
            space.page_table_mut().retire_empty(self.span, self.region);
            self.span += SUPERPAGE;
        }
        self.span >= end
    }
}

/// Phase C: after the shootdown completed, free the tables phase A retired
/// and forget the region. Idempotent-ish by construction: phase A peeked the
/// same arguments. Answers the object the region mapped (0: none) — its life
/// is the caller's to re-check (RFC-0100 §1: an object nobody names dies at
/// its last unmap).
pub fn forget_range(space: &mut AddressSpace, va: usize, len: usize) -> u32 {
    space.page_table_mut().free_retired((va, len));
    space_regions::forget(space, va, len).map_or(0, |region| region.vmo)
}

/// Unmaps the exact region `(va, len)` of the space `handle`, previously returned by
/// [`map_range`]: clear with the space held, a step at a time, ONE shootdown with nothing held —
/// it reaches the harts that may hold this space — then forget. Between the steps the region is `going`
/// (`VaSpace::begin_unmap`). The `vm_unmap` syscall's body and the kernel's own callers.
/// Answers the object the region mapped, as [`forget_range`].
pub fn unmap_range(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    va: usize,
    len: usize,
) -> Result<u32, VmOpError> {
    // A space that is gone has no such region.
    let gone = |_| VmOpError::Va(VaError::NotFound);
    let (raw, mut clear) = {
        let mut space = spaces.get(handle).map_err(gone)?;
        (space.raw(), Clear::begin(&mut space, va, len)?)
    };
    while !clear.step(&mut *spaces.get(handle).map_err(gone)?) {}
    // RFC-0102: no lock across a wait for another hart — a late acknowledgement is a whole
    // round, and every thread of the process would wait it out at the space.
    let _ = crate::smp::tlb::shootdown_of(raw);
    let mut space = spaces.get(handle).map_err(gone)?;
    Ok(forget_range(&mut space, va, len))
}

/// Map physically contiguous runs `(pa, len)` back to back at the CALLER-chosen `va` — an exec
/// segment's link address (ADR-0080): the frames of a sealed image, recorded as one `Fixed`
/// region naming the object from its byte `offset`, so the object outlives its capabilities
/// while the process runs and dies at the reap (RFC-0100 §1). The va must lie outside the
/// managed window and over no tracked region. RECORD-THEN-MAP as `map_runs`.
pub fn map_runs_at(
    space: &mut AddressSpace,
    va: usize,
    runs: &[(usize, usize)],
    flags: PageFlags,
    vmo: u32,
    offset: usize,
) -> Result<(), VmOpError> {
    let Some(&(pa, _)) = runs.first() else { return Err(VmOpError::Va(VaError::BadInput)) };
    if vmo == 0 || va % PAGE_SIZE != 0 {
        return Err(VmOpError::Va(VaError::BadInput));
    }
    let mut len = 0usize;
    for &(run_pa, run_len) in runs {
        if run_len == 0 || run_len % PAGE_SIZE != 0 || run_pa % PAGE_SIZE != 0 {
            return Err(VmOpError::Va(VaError::BadInput));
        }
        len = len.checked_add(run_len).ok_or(VmOpError::Va(VaError::BadInput))?;
    }
    space.va_space().admits_fixed(va, len).map_err(VmOpError::Va)?;
    let region = VaRegion {
        va,
        len,
        pa,
        flags: flags.bits(),
        kind: RegionKind::Fixed,
        vmo,
        offset,
        lazy: false,
        going: false,
    };
    space_regions::record(space, region)?;
    let mut mapped_end = va;
    let mut at = va;
    let planned = runs.iter().try_for_each(|&(run_pa, run_len)| {
        let r = execute_plan(space, at, run_pa, run_len, flags, &mut mapped_end);
        at += run_len;
        r
    });
    if let Err(err) = planned {
        rollback(space, va, mapped_end);
        let _ = space_regions::forget(space, va, len);
        log_error!(
            target: "vm",
            "VM-MAP-FAIL reason=pte-fixed va=0x{:x} mapped_to=0x{:x} err={:?}",
            va,
            mapped_end,
            err
        );
        return Err(VmOpError::Map(err));
    }
    fence_asid(space.asid());
    Ok(())
}

/// Leaf span (4 KiB or 2 MiB) mapped at `va`, or `None`. The selftest oracle
/// for superpage promotion: proves the 2 MiB leaf EXISTS instead of assuming
/// the plan produced one. Read-only sibling of the `page_table` walkers.
#[must_use]
pub fn leaf_span_at(space: &AddressSpace, va: usize) -> Option<usize> {
    use super::page_table::{vpn_indices, LEAF_PERMS};
    const SPAN_BY_LEVEL: [usize; 3] = [1 << 30, SUPERPAGE, PAGE_SIZE];
    let idx = vpn_indices(va);
    let mut page = space.page_table().root.as_ptr().cast_const();
    for (level, span) in SPAN_BY_LEVEL.into_iter().enumerate() {
        // vpn_indices returns [vpn2, vpn1, vpn0] — already top-down walk order.
        let entry = unsafe { (*page).entries[idx[level]] };
        if entry & PageFlags::VALID.bits() == 0 {
            return None;
        }
        if entry & LEAF_PERMS.bits() != 0 {
            return Some(span);
        }
        page = crate::phys::phys_to_virt(((entry >> 10) & ((1usize << 44) - 1)) << 12) as *const _;
    }
    None
}

/// The selftest oracle for the tables an unmap gives back, on a 2 MiB span of
/// the space `handle`'s window no region uses (direct table edits, nothing recorded): a
/// lone 4 KiB leaf mapped and unmapped, its emptied tables retired and freed
/// after a shootdown, the table pages as before (`reclaimed`); then a leaf
/// left behind empty as a failed map leaves one, a superpage over the span
/// from the 2 MiB-aligned page inside `[pa, pa + 4 MiB)` mapped as 4 KiB
/// leaves into it, translating, and given back (`fallback`).
#[must_use]
pub fn table_reclaim_probe(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    pa: usize,
    flags: PageFlags,
) -> (bool, bool) {
    // 256 MiB into the window: far past every region the selftest maps.
    let span = (super::USER_VM_WINDOW_BASE + 128 * SUPERPAGE) & !(SUPERPAGE - 1);
    let region = (span, PAGE_SIZE);
    let pa_2m = (pa + SUPERPAGE - 1) & !(SUPERPAGE - 1);
    // Three holds of the space, a shootdown between two of them with nothing held (RFC-0102:
    // no lock across a wait for another hart).
    let Ok(mut space) = spaces.get(handle) else { return (false, false) };
    let pt = space.page_table_mut();
    let before = pt.allocated_pages();
    let mapped = pt.map(span, pa, flags).is_ok() && pt.allocated_pages() > before;
    let unmapped = pt.unmap_leaf(span) == Ok(PAGE_SIZE);
    let retired = pt.retire_empty(span, region);
    drop(space);
    crate::smp::tlb::shootdown_all();

    let Ok(mut space) = spaces.get(handle) else { return (false, false) };
    let pt = space.page_table_mut();
    pt.free_retired(region);
    let reclaimed = mapped
        && unmapped
        && retired >= 1
        && pt.allocated_pages() == before
        && pt.retired_tables() == 0;
    // A table left behind under the span, as a failed map's rollback leaves it.
    let left = pt.map(span, pa, flags).is_ok() && pt.unmap_leaf(span).is_ok();
    let paged = pt.map_span(span, pa_2m, flags) == Ok(PAGE_SIZE);
    let translates = pt.translate(span + 5 * PAGE_SIZE + 8) == Some(pa_2m + 5 * PAGE_SIZE + 8);
    let mut cleared = 0;
    for i in 0..super::page_table::PT_ENTRIES {
        cleared += usize::from(pt.unmap_leaf(span + i * PAGE_SIZE).is_ok());
    }
    pt.retire_empty(span, region);
    drop(space);
    crate::smp::tlb::shootdown_all();

    let Ok(mut space) = spaces.get(handle) else { return (false, false) };
    let pt = space.page_table_mut();
    pt.free_retired(region);
    let fallback = left
        && paged
        && translates
        && cleared == super::page_table::PT_ENTRIES
        && pt.allocated_pages() == before;
    (reclaimed, fallback)
}

fn execute_plan(
    space: &mut AddressSpace,
    va: usize,
    pa: usize,
    len: usize,
    flags: PageFlags,
    mapped_end: &mut usize,
) -> Result<(), MapError> {
    for chunk in superpage_plan(va, pa, len).into_iter().flatten() {
        let step = if chunk.superpage { SUPERPAGE } else { PAGE_SIZE };
        let mut off = 0;
        while off < chunk.len {
            let (cva, cpa) = (chunk.va + off, chunk.pa + off);
            if chunk.superpage {
                // One leaf, or 4 KiB leaves where a table already sits under the span.
                space.page_table_mut().map_span(cva, cpa, flags)?;
            } else {
                space.page_table_mut().map(cva, cpa, flags)?;
            }
            off += step;
            *mapped_end = cva + step;
        }
    }
    Ok(())
}

fn rollback(space: &mut AddressSpace, va: usize, mapped_end: usize) {
    let mut cursor = va;
    while cursor < mapped_end {
        match space.page_table_mut().unmap_leaf(cursor) {
            Ok(size) => cursor += size,
            Err(_) => cursor += PAGE_SIZE,
        }
    }
}
