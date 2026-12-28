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
use crate::accounting::charge::{Account, Over};
use crate::va_space::{map_step, superpage_plan, RegionKind, VaError, VaRegion, SUPERPAGE};
use alloc::sync::Arc;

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
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    (pa, len): (usize, usize),
    flags: PageFlags,
    kind: RegionKind,
    vmo: u32,
) -> Result<usize, VmOpError> {
    map_runs(spaces, handle, &[(pa, len)], flags, kind, vmo, 0)
}

/// The bytes `runs` span, each run whole pages.
fn total(runs: &[(usize, usize)]) -> Result<usize, VmOpError> {
    let mut len = 0usize;
    for &(run_pa, run_len) in runs {
        if run_len == 0 || run_len % PAGE_SIZE != 0 || run_pa % PAGE_SIZE != 0 {
            return Err(VmOpError::Va(VaError::BadInput));
        }
        len = len.checked_add(run_len).ok_or(VmOpError::Va(VaError::BadInput))?;
    }
    Ok(len)
}

/// A recorded region's leaves, written in steps short enough to hold the space for (TASK-0330
/// P10: an image's text took 235 us in one hold, a surface's mapping 116 us). The region is
/// recorded unsettled before the first leaf: its va is nobody else's, no fault fills it and no
/// unmap takes it, so the space may be free between two steps.
struct Fill<'a> {
    runs: &'a [(usize, usize)],
    flags: PageFlags,
    /// The run being written and the bytes of it that are.
    run: usize,
    done: usize,
    /// Where the next leaf goes.
    at: usize,
}

impl Fill<'_> {
    /// Leaves one step writes; a 2 MiB span that fell to 512 of them ends its step.
    const LEAVES: usize = 128;

    /// One step with the space held; whether every run is written.
    fn step(&mut self, space: &mut AddressSpace) -> Result<bool, MapError> {
        let mut left = Self::LEAVES;
        loop {
            let Some(&(pa, len)) = self.runs.get(self.run) else { return Ok(true) };
            if self.done == len {
                (self.run, self.done) = (self.run + 1, 0);
                continue;
            }
            if left == 0 {
                return Ok(false);
            }
            let bytes = map_step(self.at, pa + self.done, len - self.done, left);
            let wrote = execute_plan(space, self.at, pa + self.done, bytes, self.flags)?;
            self.at += bytes;
            self.done += bytes;
            left = left.saturating_sub(wrote);
        }
    }
}

/// How a map in steps ended short.
enum Short {
    /// Nothing is recorded.
    Refused(VmOpError),
    /// The region `(va, len)` is recorded unsettled with its leaves written up to `at`.
    Partial { raw: u32, region: (usize, usize), at: usize, err: MapError },
}

/// RECORD-THEN-MAP in steps: `place` records the region for `len` bytes of `runs`, unsettled;
/// its leaves are written a step to a hold — the first in the hold that recorded it, so a
/// mapping of one step is whole in one hold — and the last step's hold settles it.
fn fill_recorded(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    runs: &[(usize, usize)],
    flags: PageFlags,
    place: impl FnOnce(&mut AddressSpace, usize) -> Result<VaRegion, VmOpError>,
) -> Result<usize, Short> {
    // A space that is gone took the region with it.
    let gone = |_| Short::Refused(VmOpError::Va(VaError::NotFound));
    let len = total(runs).map_err(Short::Refused)?;
    let mut space = spaces.get(handle).map_err(gone)?;
    let raw = space.raw();
    let region = place(&mut space, len).map_err(Short::Refused)?;
    let mut fill = Fill { runs, flags, run: 0, done: 0, at: region.va };
    loop {
        match fill.step(&mut space) {
            Ok(true) => break,
            Ok(false) => {
                drop(space);
                space = spaces.get(handle).map_err(gone)?;
            }
            Err(err) => {
                return Err(Short::Partial { raw, region: (region.va, len), at: fill.at, err })
            }
        }
    }
    // Nobody could take the region meanwhile (`VaSpace::settle`).
    let _ = space_regions::settle(&mut space, region.va, len);
    fence_asid(space.asid());
    Ok(region.va)
}

/// Map physically contiguous runs `(pa, len)` back to back at ONE
/// kernel-chosen va (TASK-0286 P3a: a page-backed VMO is its runs). The va
/// is chosen so the first run keeps its 2 MiB phase; later runs of a
/// largest-first object are superpage-aligned by construction, so every
/// eligible run promotes. One region records the whole span, from the object's byte `offset`.
/// The leaves are written in steps ([`fill_recorded`]); a failure between them takes the
/// region down as an unmap would — clear, one shootdown, forget.
pub fn map_runs(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    runs: &[(usize, usize)],
    flags: PageFlags,
    kind: RegionKind,
    vmo: u32,
    offset: usize,
) -> Result<usize, VmOpError> {
    let Some(&(pa, _)) = runs.first() else { return Err(VmOpError::Va(VaError::BadInput)) };
    let place = |space: &mut AddressSpace, len: usize| {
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
        let (lazy, unsettled) = (false, true);
        let bits = flags.bits();
        let region = VaRegion { va, len, pa, flags: bits, kind, vmo, offset, lazy, unsettled };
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
        Ok(region)
    };
    match fill_recorded(spaces, handle, runs, flags, place) {
        Ok(va) => Ok(va),
        Err(Short::Refused(err)) => Err(err),
        Err(Short::Partial { raw, region: (va, len), at, err }) => {
            log_error!(
                target: "vm",
                "VM-MAP-FAIL reason=pte va=0x{:x} mapped_to=0x{:x} err={:?}",
                va,
                at,
                err
            );
            // Another thread may have touched a leaf written so far: the region goes as an
            // unmapped one does, and a mid-plan failure still leaves nothing.
            let _ = take_down(spaces, handle, raw, Clear::of(va, len));
            Err(VmOpError::Map(err))
        }
    }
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
    if len == 0 || !len.is_multiple_of(PAGE_SIZE) || !offset.is_multiple_of(PAGE_SIZE) || vmo == 0 {
        return Err(VmOpError::Va(VaError::BadInput));
    }
    let va = space
        .va_space()
        .find_hole(len, PAGE_SIZE, 0)
        .ok_or(VmOpError::Va(VaError::WindowExhausted))?;
    let (pa, lazy, unsettled) = (0, true, false);
    let bits = flags.bits();
    let region = VaRegion { va, len, pa, flags: bits, kind, vmo, offset, lazy, unsettled };
    space_regions::record(space, region)?;
    Ok(va)
}

/// A thread's stack (RFC-0124 §4) in the space `handle`: `stack_len` bytes of lazy memory above
/// one guard page at a kernel-chosen va, over a new object nothing names but the region — it
/// goes with the region ([`release_stack`]) or with the space. Answers the region `(va, len)`:
/// its lowest page is the guard (`VaRegion::guards`), its end the stack's top.
///
/// `payer` (ADR-0118) is the account of the thread's process: the stack and its guard are an
/// object that process pays for, refused past its limit before anything exists. A stack that
/// is not mapped after all goes back here, and its charge with it.
pub fn map_stack(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    stack_len: usize,
    payer: Option<&Arc<Account>>,
) -> Result<(usize, usize), StackError> {
    let len = stack_len + crate::thread_rules::GUARD;
    let reach = crate::dma_reach::DmaReach::ALL;
    // Held by this call until the region names it; then by the region alone.
    let (vmo, first) = super::vmo::create(len, super::vmo::VmoKind::Lazy, &reach, payer).map_err(
        |err| match err {
            super::vmo::VmoError::OverLimit(over) => StackError::Over(over),
            _ => StackError::Op(VmOpError::Map(MapError::OutOfMemory)),
        },
    )?;
    let flags = PageFlags::VALID | PageFlags::USER | PageFlags::READ | PageFlags::WRITE;
    let gone = |_| VmOpError::Va(VaError::NotFound);
    let mapped = spaces
        .get(handle)
        .map_err(gone)
        .and_then(|mut space| map_lazy(&mut space, len, flags, RegionKind::Stack, vmo, 0));
    drop(first);
    if mapped.is_err() {
        super::reclaim::orphans(&[vmo], "thread");
    }
    mapped.map(|va| (va, len)).map_err(StackError::Op)
}

/// Why a thread's stack was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackError {
    /// Its process is at its memory limit (ADR-0118): the figures of the refusal.
    Over(Over),
    /// No memory for it, or the space refused the region.
    Op(VmOpError),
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

/// The clear of one region — the first of an unmap's three steps (CLEAR-SHOOTDOWN-FORGET,
/// [`unmap_range`]): its PTEs are cleared and each intermediate table that emptied is unlinked
/// and retired with the region. The region STAYS recorded and the retired tables stay
/// allocated — neither its va nor a table page may be reused before the TLB shootdown lands.
/// In steps short enough to hold the space for (TASK-0330 P10: an 8 MiB
/// surface's 2048 leaves took 210-408 us in one hold). From `begin` on the region is unsettled:
/// no fault fills it, no second unmap takes it, so the space may be free between two steps.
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
        Ok(Self::of(region.va, region.len))
    }

    /// The clear of a region that is unsettled already: an unmap's after its `begin`, or a
    /// map's that failed between its steps.
    fn of(va: usize, len: usize) -> Self {
        Self { region: (va, len), cursor: va, span: va & !(SUPERPAGE - 1) }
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

/// The third step: after the shootdown completed, free the tables the clear retired and
/// forget the region. Answers the object the region mapped (0: none) — its life is the
/// caller's to re-check (RFC-0100 §1: an object nobody names dies at its last unmap).
fn forget_range(space: &mut AddressSpace, va: usize, len: usize) -> u32 {
    space.page_table_mut().free_retired((va, len));
    space_regions::forget(space, va, len).map_or(0, |region| region.vmo)
}

/// Unmaps the exact region `(va, len)` of the space `handle`, previously returned by
/// [`map_range`]: clear with the space held, a step at a time, ONE shootdown with nothing held —
/// it reaches the harts that may hold this space — then forget. Between the steps the region is
/// unsettled (`VaSpace::begin_unmap`). The `vm_unmap` syscall's body and the kernel's own
/// callers. Answers the object the region mapped, as [`forget_range`].
pub fn unmap_range(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    va: usize,
    len: usize,
) -> Result<u32, VmOpError> {
    let (raw, clear) = {
        // A space that is gone has no such region.
        let mut space = spaces.get(handle).map_err(|_| VmOpError::Va(VaError::NotFound))?;
        (space.raw(), Clear::begin(&mut space, va, len)?)
    };
    take_down(spaces, handle, raw, clear)
}

/// The kernel's release of the thread stack `(va, len)` of the space `handle` at its thread's
/// reap (RFC-0124 §4) — [`unmap_range`] for the one region userspace may not take down. Answers
/// the stack's object, the caller's to judge; a space that is gone has no such region.
pub fn release_stack(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    va: usize,
    len: usize,
) -> Result<u32, VmOpError> {
    let (raw, clear) = {
        let mut space = spaces.get(handle).map_err(|_| VmOpError::Va(VaError::NotFound))?;
        let region =
            space_regions::begin_stack_release(&mut space, va, len).map_err(VmOpError::Va)?;
        (space.raw(), Clear::of(region.va, region.len))
    };
    take_down(spaces, handle, raw, clear)
}

/// An unsettled region's way out: its leaves cleared a step to a hold, one shootdown with
/// nothing held, then the forget.
fn take_down(
    spaces: &AddressSpaceManager,
    handle: super::AsHandle,
    raw: u32,
    mut clear: Clear,
) -> Result<u32, VmOpError> {
    let gone = |_| VmOpError::Va(VaError::NotFound);
    while !clear.step(&mut *spaces.get(handle).map_err(gone)?) {}
    // RFC-0102: no lock across a wait for another hart — a late acknowledgement is a whole
    // round, and every thread of the process would wait it out at the space.
    let _ = crate::smp::tlb::shootdown_of(raw);
    let mut space = spaces.get(handle).map_err(gone)?;
    Ok(forget_range(&mut space, clear.region.0, clear.region.1))
}

/// Map physically contiguous runs `(pa, len)` back to back at the CALLER-chosen `va` — an exec
/// segment's link address (ADR-0080): the frames of a sealed image, recorded as one `Fixed`
/// region naming the object from its byte `offset`, so the object outlives its capabilities
/// while the process runs and dies at the reap (RFC-0100 §1). The va must lie outside the
/// managed window and over no tracked region. RECORD-THEN-MAP in steps as `map_runs`; a
/// failure between them leaves the region unsettled in a space no task runs in yet — its
/// caller's to destroy (`exec::load_image`).
pub fn map_runs_at(
    spaces: &AddressSpaceManager,
    (handle, va): (super::AsHandle, usize),
    runs: &[(usize, usize)],
    flags: PageFlags,
    vmo: u32,
    offset: usize,
) -> Result<(), VmOpError> {
    let Some(&(pa, _)) = runs.first() else { return Err(VmOpError::Va(VaError::BadInput)) };
    if vmo == 0 || va % PAGE_SIZE != 0 {
        return Err(VmOpError::Va(VaError::BadInput));
    }
    let place = |space: &mut AddressSpace, len: usize| {
        space.va_space().admits_fixed(va, len).map_err(VmOpError::Va)?;
        let (kind, lazy, unsettled) = (RegionKind::Fixed, false, true);
        let bits = flags.bits();
        let region = VaRegion { va, len, pa, flags: bits, kind, vmo, offset, lazy, unsettled };
        space_regions::record(space, region)?;
        Ok(region)
    };
    match fill_recorded(spaces, handle, runs, flags, place) {
        Ok(_) => Ok(()),
        Err(Short::Refused(err)) => Err(err),
        Err(Short::Partial { at, err, .. }) => {
            log_error!(
                target: "vm",
                "VM-MAP-FAIL reason=pte-fixed va=0x{:x} mapped_to=0x{:x} err={:?}",
                va,
                at,
                err
            );
            Err(VmOpError::Map(err))
        }
    }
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
    // A table left behind under the span: a 4 KiB leaf mapped there and cleared again.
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

/// Maps `[va, va + len)` to `[pa, pa + len)` as the superpage plan tiles it; answers the leaves
/// written.
fn execute_plan(
    space: &mut AddressSpace,
    va: usize,
    pa: usize,
    len: usize,
    flags: PageFlags,
) -> Result<usize, MapError> {
    let mut wrote = 0;
    for chunk in superpage_plan(va, pa, len).into_iter().flatten() {
        let step = if chunk.superpage { SUPERPAGE } else { PAGE_SIZE };
        let mut off = 0;
        while off < chunk.len {
            let (cva, cpa) = (chunk.va + off, chunk.pa + off);
            if chunk.superpage {
                // One leaf, or 4 KiB leaves where a table already sits under the span.
                wrote += SUPERPAGE / space.page_table_mut().map_span(cva, cpa, flags)?;
            } else {
                space.page_table_mut().map(cva, cpa, flags)?;
                wrote += 1;
            }
            off += step;
        }
    }
    Ok(wrote)
}
