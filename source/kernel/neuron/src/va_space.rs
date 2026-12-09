// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the per-address-space VA allocation POLICY (RFC-0085) — which
//! virtual addresses are taken, which are free, and where the next mapping
//! goes. The kernel picks addresses; userspace receives them. Before this,
//! userspace invented VAs (gpud hand-carved ~450 MiB across two
//! never-freeing bump allocators; six components copied the same MMIO
//! window constant) and the page table was the only record — no hole
//! finding, no unmap, overlaps discovered by the kernel refusing a PTE
//! tens of megabytes into a loop.
//!
//! NOT target-gated (pure usize logic) so the tests run on host — same
//! rationale as `image_allocs`/`vmo_ro`. This module is the HOST-PROVEN
//! half; the syscall layer (`syscall/api/vm_map.rs`) is a thin shell that
//! feeds it capability-derived facts and executes its decisions against
//! the page table.
//!
//! OWNERS: @kernel-mm-team
//! STATUS: Functional (RFC-0085 Phase 1)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below — the proofs that would catch a wrong
//!   design (determinism golden sequence, first-fit reuse, phase-aligned
//!   holes, exhaustion leaves state untouched, bounded fuzz invariant)
//! INVARIANTS: regions pairwise disjoint, va-sorted, in-window for
//!   kernel-chosen kinds; the table grows with its use, bounded by the pool
//!   (ADR-0093) — a `vm_map` that cannot be RECORDED is REFUSED (never map
//!   without a record); Fixed records that do not fit are COUNTED, never
//!   silently forgotten.

use alloc::vec::Vec;

/// Records the table grows by at least, each time it is full (TASK-0352 P7,
/// ADR-0093): doubling from here. A typical service tracks ~33 (gpud: MMIO +
/// queue/pool windows + 2D resources + virgl backings + framebuffer + exec-time
/// Fixed records); the kernel heap above its reserve bounds the rest, never a
/// constant (64 did, until the 29th app).
const GROWTH: usize = 16;

const PAGE: usize = 4096;
/// One page, exported for the tracked-map shell.
pub const PAGE_LEN: usize = PAGE;

/// What a region is backed by — determines who may unmap it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RegionKind {
    /// `vm_map`-created VMO mapping (userspace may `vm_unmap`).
    Vmo,
    /// `mmio_map_auto`-created device window (userspace may `vm_unmap`).
    Mmio,
    /// Kernel-placed: ELF segments, stack, meta/info pages, legacy fixed-VA
    /// maps. NOT unmappable from userspace — the loader's memory is kernel
    /// property.
    Fixed,
    /// A thread's stack with its guard page (RFC-0124 §4): kernel-placed in the managed
    /// window over a lazy object; the region's LOWEST page is the guard — recorded, so its va
    /// is nobody else's, and never committed. Not unmappable from userspace: the kernel takes
    /// it down when the thread is reaped ([`VaSpace::begin_stack_release`]).
    Stack,
}

impl VaRegion {
    /// Whether `page` is a page of this region no touch ever fills: a thread stack's guard.
    #[must_use]
    pub fn guards(&self, page: usize) -> bool {
        self.kind == RegionKind::Stack && page & !(PAGE - 1) == self.va
    }
}

/// One tracked mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaRegion {
    pub va: usize,
    pub len: usize,
    /// Backing physical base — the `vmo_destroy` guard needs to answer
    /// "does this address space still map that physical range?".
    pub pa: usize,
    /// PageFlags bits as plain usize (keeps the module pure).
    pub flags: usize,
    pub kind: RegionKind,
    /// The VMO the region maps (`mm::vmo` id; 0 = none: MMIO, kernel-placed).
    pub vmo: u32,
    /// The byte of the VMO mapped at `va` — a fault at `va + d` names the object's byte
    /// `offset + d` (TASK-0333 6b-1).
    pub offset: usize,
    /// The VMO is lazy (ADR-0077): its pages are committed and mapped on first touch, so the
    /// region has no physical base (`pa` is 0) and a fault inside it may be a missing page.
    pub lazy: bool,
    /// Its leaves are not what the record says, between two holds of the space: an unmap
    /// cleared it and has not forgotten it yet (`begin_unmap`), or a map recorded it and is
    /// still writing it (`settle` ends that). Recorded so its va is nobody else's, filled by no
    /// fault, and not to be unmapped by anyone but the path that made it so.
    pub unsettled: bool,
}

/// Why an operation was refused. Every variant maps to exactly one errno at
/// the syscall boundary (ADR-0054: no wildcard arms).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VaError {
    /// No hole of the requested size/alignment left in the window (ENOMEM).
    WindowExhausted,
    /// The region table could not grow: the kernel heap above its reserve refused one more
    /// record (ADR-0093; ENOSPC). State is untouched.
    TableFull,
    /// Unmap: nothing recorded at this va (ENOENT).
    NotFound,
    /// Unmap: a region exists at this va but with a different length —
    /// v1 unmaps exact whole regions only (EINVAL).
    LenMismatch,
    /// Unmap: the region is `Fixed` — kernel property (EPERM).
    FixedRegion,
    /// Malformed input: zero length, unaligned, or arithmetic overflow
    /// (EINVAL).
    BadInput,
    /// A caller-chosen VA overlaps a tracked region or lies inside the
    /// kernel-managed window (EEXIST / EPERM at the boundary).
    Occupied,
}

/// The per-address-space region table + the managed window it allocates in.
///
/// The window bounds are FIELDS (not consts) so the policy is testable with
/// small windows on the host; the kernel constructs it with
/// `mm::USER_VM_WINDOW`.
#[derive(Clone)]
pub struct VaSpace {
    regions: Vec<VaRegion>,
    /// Fixed records that did not fit — counted, never forgotten.
    untracked: usize,
    /// Peak region count (observability: exhaustion must be visible before
    /// it bites).
    peak: usize,
    window_base: usize,
    window_len: usize,
}

impl VaSpace {
    #[must_use]
    pub const fn new(window_base: usize, window_len: usize) -> Self {
        Self { regions: Vec::new(), untracked: 0, peak: 0, window_base, window_len }
    }

    #[must_use]
    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    /// Records the table holds before it must grow (observability; the tests' seam).
    #[must_use]
    pub fn region_capacity(&self) -> usize {
        self.regions.capacity()
    }

    /// The tracked regions in va-order (accounting reads them, TASK-0286 P5).
    #[must_use]
    pub fn regions(&self) -> &[VaRegion] {
        &self.regions
    }

    /// The regions at or above `va`, in va-order: where a reader in steps resumes — behind
    /// the end of the last region it read, so each region that stays is read exactly once
    /// whatever is mapped or unmapped between two of its steps.
    #[must_use]
    pub fn regions_from(&self, va: usize) -> &[VaRegion] {
        &self.regions[self.regions.partition_point(|r| r.va < va)..]
    }

    #[must_use]
    pub fn peak_regions(&self) -> usize {
        self.peak
    }

    #[must_use]
    pub fn untracked_fixed(&self) -> usize {
        self.untracked
    }

    /// `(va, len)` of the i-th region in va-order (observability + the fuzz
    /// invariant walk). Out of range returns `(0, 0)`.
    #[must_use]
    pub fn region_at(&self, index: usize) -> (usize, usize) {
        self.regions.get(index).map_or((0, 0), |r| (r.va, r.len))
    }

    fn window_end(&self) -> usize {
        self.window_base + self.window_len
    }

    /// The regions overlapping `[va, va+len)`, as an index into the table.
    fn first_overlap(&self, va: usize, len: usize) -> Option<usize> {
        let end = va.checked_add(len)?;
        self.regions.iter().position(|r| va < r.va + r.len && r.va < end)
    }

    /// Largest free hole in the window (observability for ENOMEM logs).
    #[must_use]
    pub fn largest_free_hole(&self) -> usize {
        let mut cursor = self.window_base;
        let mut best = 0;
        for r in self.regions.iter().filter(|r| r.va >= self.window_base) {
            if r.va > cursor {
                best = best.max(r.va - cursor);
            }
            cursor = cursor.max(r.va + r.len);
        }
        best.max(self.window_end().saturating_sub(cursor))
    }

    /// Lowest `va` in the window with `va ≡ phase (mod align)` such that
    /// `[va, va+len)` is free. First-fit: deterministic, O(regions).
    ///
    /// `align` must be a power of two; `phase < align`. This is the whole
    /// superpage story from the allocator's side: for a ≥2 MiB mapping the
    /// caller passes `align = 2 MiB, phase = pa % 2 MiB`, so the interior
    /// spans of the chosen va are 2 MiB-congruent with the physical pages
    /// and promote to superpage leaves.
    #[must_use]
    pub fn find_hole(&self, len: usize, align: usize, phase: usize) -> Option<usize> {
        if len == 0 || !align.is_power_of_two() || phase >= align || !len.is_multiple_of(PAGE) {
            return None;
        }
        // Candidate holes: before each in-window region, and after the last.
        // Regions are va-sorted, so walk gaps in order and take the first fit.
        let mut cursor = self.window_base;
        for r in self.regions.iter().filter(|r| r.va + r.len > self.window_base) {
            if let Some(va) = fit(cursor, r.va.min(self.window_end()), len, align, phase) {
                return Some(va);
            }
            cursor = cursor.max(r.va + r.len);
        }
        fit(cursor, self.window_end(), len, align, phase)
    }

    /// Records a kernel-chosen mapping (`Vmo`/`Mmio`). The caller obtained
    /// `va` from [`find_hole`]; this re-checks every invariant anyway —
    /// refuse, don't trust (the two calls may be separated by other logic).
    pub fn insert(&mut self, region: VaRegion) -> Result<(), VaError> {
        if region.len == 0
            || !region.va.is_multiple_of(PAGE)
            || !region.len.is_multiple_of(PAGE)
            || region.va.checked_add(region.len).is_none()
        {
            return Err(VaError::BadInput);
        }
        if region.kind != RegionKind::Fixed {
            let inside =
                region.va >= self.window_base && region.va + region.len <= self.window_end();
            if !inside {
                return Err(VaError::BadInput);
            }
        }
        if self.first_overlap(region.va, region.len).is_some() {
            return Err(VaError::Occupied);
        }
        self.reserve_one()?;
        let at = self.regions.partition_point(|r| r.va < region.va);
        self.regions.insert(at, region);
        self.peak = self.peak.max(self.regions.len());
        Ok(())
    }

    /// Room for one more record. The table grows with its use (ADR-0093): doubling, by at least
    /// `GROWTH`, each growth above the kernel heap's reserve (ADR-0091) — or `TableFull`, and the
    /// mapping that asked is refused, never half recorded.
    fn reserve_one(&mut self) -> Result<(), VaError> {
        if self.regions.len() < self.regions.capacity() {
            return Ok(());
        }
        let more = self.regions.capacity().max(GROWTH);
        let bytes = more.checked_mul(core::mem::size_of::<VaRegion>()).ok_or(VaError::TableFull)?;
        if !crate::kheap::admits(bytes) || self.regions.try_reserve(more).is_err() {
            return Err(VaError::TableFull);
        }
        Ok(())
    }

    /// Records a kernel-placed fixed mapping (exec segments, stack, legacy
    /// fixed-VA maps — all OUTSIDE the window). Overflow COUNTS instead of
    /// failing: refusing an exec because a bookkeeping table is full would
    /// invert priorities, and fixed records never feed the hole-finder, so
    /// an untracked one cannot corrupt allocation. Coalesces with a
    /// va-adjacent, pa-contiguous record of equal flags+kind so legacy
    /// per-page map loops occupy one slot, not thousands.
    pub fn record_fixed(&mut self, va: usize, len: usize, pa: usize, flags: usize) {
        if len == 0
            || !va.is_multiple_of(PAGE)
            || !len.is_multiple_of(PAGE)
            || va.checked_add(len).is_none()
        {
            self.untracked = self.untracked.saturating_add(1);
            return;
        }
        // Coalesce: the immediate left neighbour ends exactly at `va` with
        // contiguous pa and identical flags.
        let at = self.regions.partition_point(|r| r.va < va);
        if at > 0 {
            let left = &mut self.regions[at - 1];
            if left.kind == RegionKind::Fixed
                && !left.lazy
                && left.flags == flags
                && left.va + left.len == va
                && left.pa + left.len == pa
            {
                left.len += len;
                return;
            }
        }
        let region = VaRegion {
            va,
            len,
            pa,
            flags,
            kind: RegionKind::Fixed,
            vmo: 0,
            offset: 0,
            lazy: false,
            unsettled: false,
        };
        if self.insert(region).is_err() {
            self.untracked = self.untracked.saturating_add(1);
        }
    }

    /// Records kernel-placed memory backed by a lazy object (exec's `.bss` tail, a stack —
    /// ADR-0077): a `Fixed` region (userspace cannot unmap it) over the object from its start.
    /// Unlike [`Self::record_fixed`] a refusal is an ERROR: a lazy page the record does not name
    /// could never be faulted in, so the exec that asked must fail instead.
    pub fn record_lazy(
        &mut self,
        va: usize,
        len: usize,
        flags: usize,
        vmo: u32,
    ) -> Result<(), VaError> {
        if vmo == 0 {
            return Err(VaError::BadInput);
        }
        // Kernel-placed: never inside the managed window, like every fixed record.
        self.admits_fixed(va, len)?;
        self.insert(VaRegion {
            va,
            len,
            pa: 0,
            flags,
            kind: RegionKind::Fixed,
            vmo,
            offset: 0,
            lazy: true,
            unsettled: false,
        })
    }

    /// The region that contains `va` — what a page fault resolves (ADR-0077).
    #[must_use]
    pub fn find(&self, va: usize) -> Option<VaRegion> {
        let at = self.regions.partition_point(|r| r.va <= va);
        let region = *self.regions.get(at.checked_sub(1)?)?;
        (va - region.va < region.len).then_some(region)
    }

    /// Read-only twin of [`Self::remove_exact`]: validates that exactly
    /// `(va, len)` names an unmappable region and returns it, leaving the
    /// table untouched. The unmap shell peeks, clears PTEs and shoots down
    /// the TLB, and only THEN forgets the region — a region must never
    /// disappear from the record while its PTEs are still live.
    pub fn peek_exact(&self, va: usize, len: usize) -> Result<VaRegion, VaError> {
        let region = self.starting_at(va, len)?;
        if matches!(region.kind, RegionKind::Fixed | RegionKind::Stack) {
            return Err(VaError::FixedRegion);
        }
        if region.len != len {
            return Err(VaError::LenMismatch);
        }
        Ok(region)
    }

    /// The region recorded at exactly `va`, whatever its kind.
    fn starting_at(&self, va: usize, len: usize) -> Result<VaRegion, VaError> {
        if len == 0 || !va.is_multiple_of(PAGE) || !len.is_multiple_of(PAGE) {
            return Err(VaError::BadInput);
        }
        let at = self.regions.partition_point(|r| r.va < va);
        self.regions.get(at).copied().filter(|r| r.va == va).ok_or(VaError::NotFound)
    }

    /// The kernel's release of a thread's stack at its reap (RFC-0124 §4): the first step of
    /// its unmap, as [`Self::begin_unmap`] for the one kind userspace may not take down.
    /// Anything but one settled `Stack` region at exactly `(va, len)` is `NotFound`.
    pub fn begin_stack_release(&mut self, va: usize, len: usize) -> Result<VaRegion, VaError> {
        let region = self.starting_at(va, len)?;
        if region.kind != RegionKind::Stack || region.len != len || region.unsettled {
            return Err(VaError::NotFound);
        }
        self.mark_unsettled(va);
        Ok(region)
    }

    fn mark_unsettled(&mut self, va: usize) {
        let at = self.regions.partition_point(|r| r.va < va);
        if let Some(recorded) = self.regions.get_mut(at) {
            recorded.unsettled = true;
        }
    }

    /// The first step of an unmap: the region at exactly `(va, len)` stays recorded — its va
    /// is not free before the shootdown landed — and is unsettled. A fault of another thread
    /// between the clear and the forget finds no missing page to commit there (it is a touch
    /// of memory being unmapped: a fault), so no page table entry is written into a region
    /// that is going away; and a second unmap of it is refused (`NotFound`) — its forget would
    /// otherwise take whatever was mapped at this va after the first one's (TASK-0330 P3: the
    /// space is free between the steps). Answers the region as it was.
    pub fn begin_unmap(&mut self, va: usize, len: usize) -> Result<VaRegion, VaError> {
        let region = self.peek_exact(va, len)?;
        if region.unsettled {
            return Err(VaError::NotFound);
        }
        self.mark_unsettled(va);
        Ok(region)
    }

    /// The last step of a map in steps: the region recorded unsettled at exactly `(va, len)`
    /// has all its leaves. Until here no unmap takes it (`begin_unmap` answers `NotFound`, as
    /// for an address nobody was handed yet), so it is still the region the map recorded.
    pub fn settle(&mut self, va: usize, len: usize) -> Result<(), VaError> {
        let at = self.regions.partition_point(|r| r.va < va);
        match self.regions.get_mut(at) {
            Some(region) if region.va == va && region.len == len && region.unsettled => {
                region.unsettled = false;
                Ok(())
            }
            _ => Err(VaError::NotFound),
        }
    }

    /// Unmap bookkeeping: removes the region at exactly `(va, len)`.
    /// Returns the removed region so the shell can clear its PTEs.
    pub fn remove_exact(&mut self, va: usize, len: usize) -> Result<VaRegion, VaError> {
        let region = match self.starting_at(va, len)? {
            // A stack in its release is the kernel's to forget (`begin_stack_release`).
            stack if stack.kind == RegionKind::Stack && stack.unsettled && stack.len == len => {
                stack
            }
            _ => self.peek_exact(va, len)?,
        };
        let at = self.regions.partition_point(|r| r.va < va);
        self.regions.remove(at);
        Ok(region)
    }

    /// Does any live region map part of the physical range `[pa, pa+len)`?
    /// The `vmo_destroy` guard: destroying a VMO this address space still
    /// maps would leave live PTEs onto recycled arena pages.
    #[must_use]
    pub fn any_backed_by(&self, pa: usize, len: usize) -> bool {
        let Some(end) = pa.checked_add(len) else {
            return false;
        };
        // A lazy region has no physical base: its object's own count of mappers guards it.
        self.regions
            .iter()
            .any(|r| r.kind != RegionKind::Fixed && !r.lazy && pa < r.pa + r.len && r.pa < end)
    }

    /// Every VMO a live region maps, each once (`0` = no object: MMIO, kernel-placed) — what
    /// a reaped task's space may leave orphaned (TASK-0333 6a, RFC-0100 §1).
    pub fn vmo_ids(&self, out: &mut Vec<u32>) {
        for region in &self.regions {
            if region.vmo != 0 && !out.contains(&region.vmo) {
                out.push(region.vmo);
            }
        }
    }

    /// Is `[va, va+len)` free of tracked regions AND outside the managed
    /// window? The legacy fixed-VA syscall's admission check: it may map
    /// anywhere EXCEPT into the kernel's window (that is the invariant that
    /// keeps the hole-finder sound without consulting the page table).
    pub fn admits_fixed(&self, va: usize, len: usize) -> Result<(), VaError> {
        let Some(end) = va.checked_add(len) else {
            return Err(VaError::BadInput);
        };
        if end > self.window_base && va < self.window_end() {
            return Err(VaError::Occupied);
        }
        if self.first_overlap(va, len).is_some() {
            return Err(VaError::Occupied);
        }
        Ok(())
    }
}

/// First `va >= start` with `va ≡ phase (mod align)` and `va + len <= end`.
fn fit(start: usize, end: usize, len: usize, align: usize, phase: usize) -> Option<usize> {
    if start >= end {
        return None;
    }
    let rem = (start.wrapping_sub(phase)) & (align - 1);
    let va = if rem == 0 { start } else { start.checked_add(align - rem)? };
    let stop = va.checked_add(len)?;
    (stop <= end).then_some(va)
}

/// The 2 MiB superpage size.
pub const SUPERPAGE: usize = 2 * 1024 * 1024;

/// One chunk of a mapping plan.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MapChunk {
    pub va: usize,
    pub pa: usize,
    pub len: usize,
    pub superpage: bool,
}

/// The next step of a map written in steps (TASK-0330 P10: no hold of a space as long as the
/// range its caller names): the bytes to map from `va`/`pa` with `rest` bytes of the run left
/// — at most `leaves` 4K pages, or one whole 2 MiB span (what it costs is the page table's to
/// say: one leaf, or 512 where a table already sits under it). Every cut is where
/// [`superpage_plan`] of the whole run cuts or inside a stretch of 4K pages, so the steps
/// write the leaves the one plan would.
#[must_use]
pub fn map_step(va: usize, pa: usize, rest: usize, leaves: usize) -> usize {
    let pages = rest.min(leaves.max(1) * PAGE);
    if (va ^ pa) & (SUPERPAGE - 1) != 0 {
        return pages;
    }
    match va & (SUPERPAGE - 1) {
        0 if rest >= SUPERPAGE => SUPERPAGE,
        0 => pages,
        // Up to the boundary a superpage may begin at.
        into => pages.min(SUPERPAGE - into),
    }
}

/// Tiles `[va, va+len)` into head 4K pages, interior 2 MiB superpages, and
/// tail 4K pages — maximal superpage coverage when `va ≡ pa (mod 2 MiB)`
/// (which the phase-aware [`VaSpace::find_hole`] guarantees for kernel-chosen
/// VAs). When the congruence does not hold, the whole range tiles as 4K.
///
/// Pure and bounded: at most 3 logical chunks; the executor iterates pages
/// within them.
#[must_use]
pub fn superpage_plan(va: usize, pa: usize, len: usize) -> [Option<MapChunk>; 3] {
    let mut out = [None, None, None];
    if len == 0 {
        return out;
    }
    let congruent = (va & (SUPERPAGE - 1)) == (pa & (SUPERPAGE - 1));
    let head_end = (va + SUPERPAGE - 1) & !(SUPERPAGE - 1);
    let body_end = (va + len) & !(SUPERPAGE - 1);
    if !congruent || body_end <= head_end || body_end - head_end < SUPERPAGE {
        out[0] = Some(MapChunk { va, pa, len, superpage: false });
        return out;
    }
    let mut idx = 0;
    if head_end > va {
        let head = head_end - va;
        out[idx] = Some(MapChunk { va, pa, len: head, superpage: false });
        idx += 1;
    }
    out[idx] = Some(MapChunk {
        va: head_end,
        pa: pa + (head_end - va),
        len: body_end - head_end,
        superpage: true,
    });
    idx += 1;
    if va + len > body_end {
        out[idx] = Some(MapChunk {
            va: body_end,
            pa: pa + (body_end - va),
            len: va + len - body_end,
            superpage: false,
        });
    }
    out
}
