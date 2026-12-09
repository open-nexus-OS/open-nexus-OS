// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Sv39 page-table implementation with lazy allocation of intermediate levels
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: QEMU selftests + boot markers
//! PUBLIC API: PageTable (new/map/unmap/lookup/verify), PageFlags, MapError, PAGE_SIZE
//! DEPENDS_ON: bitflags, core alloc (optional static pool behind features)
//! INVARIANTS: Enforce W^X (`PermissionDenied`), canonical Sv39 ranges, 4096-byte alignment
//! ADR: docs/adr/0001-runtime-roles-and-boundaries.md

extern crate alloc;

use alloc::vec::Vec;
use core::marker::PhantomData;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use bitflags::bitflags;

/// Size of a single page in bytes.
pub const PAGE_SIZE: usize = 4096;
/// Number of entries per Sv39 page-table page.
pub(super) const PT_ENTRIES: usize = 512;
/// Size of an Sv39 level-1 leaf mapping.
pub const HUGE_PAGE_SIZE_2M: usize = 2 * 1024 * 1024;

static PT_PAGES_LIVE: AtomicUsize = AtomicUsize::new(0);
static PT_PAGES_TOTAL: AtomicUsize = AtomicUsize::new(0);
static PT_PAGES_PEAK: AtomicUsize = AtomicUsize::new(0);

/// Frame-backed page-table allocation counters (TASK-0286 P2b: every
/// page-table page is a frame from `mm::frame_pool`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageTableAllocationStats {
    /// Page-table pages currently live.
    pub live: usize,
    /// Page-table pages ever allocated.
    pub total: usize,
    /// Peak page-table pages live at one time.
    pub peak: usize,
}

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    /// Flags stored in Sv39 page-table entries.
    pub struct PageFlags: usize {
        const VALID = 1 << 0;
        const READ = 1 << 1;
        const WRITE = 1 << 2;
        const EXECUTE = 1 << 3;
        const USER = 1 << 4;
        const GLOBAL = 1 << 5;
        const ACCESSED = 1 << 6;
        const DIRTY = 1 << 7;
    }
}

/// Error returned when manipulating page tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    /// Virtual or physical address was not page aligned.
    Unaligned,
    /// Mapping extends beyond the canonical Sv39 range.
    OutOfRange,
    /// Mapping violates the W^X policy.
    PermissionDenied,
    /// Mapping collides with an existing entry.
    Overlap,
    /// Flags do not describe a valid leaf entry.
    InvalidFlags,
    /// Unmap: no leaf is mapped at this address (RFC-0085). Reaching this
    /// from `vm_unmap` means the region table and the page table diverged —
    /// a kernel invariant violation, logged loudly at the call site.
    NotMapped,
    /// No frame for a new table page, or no heap to record it (ADR-0091): the map is refused —
    /// `ENOMEM` to a syscall, the out-of-memory kill to a fault — never a kernel panic.
    OutOfMemory,
}

#[repr(align(4096))]
pub(super) struct PageTablePage {
    pub(super) entries: [usize; PT_ENTRIES],
}

mod reclaim;

/// Three-level Sv39 page table allocating intermediate levels on demand; an unmap that empties
/// an intermediate table unlinks it and frees it once the TLB shootdown landed ([`reclaim`]).
pub struct PageTable {
    pub(super) root: NonNull<PageTablePage>,
    owned: Vec<NonNull<PageTablePage>>,
    /// Intermediate tables an unmap unlinked, each with the region `(va, len)` whose unmap did:
    /// freed by that unmap's last phase, after its shootdown (CLEAR-SHOOTDOWN-FORGET).
    retired: Vec<(usize, usize, NonNull<PageTablePage>)>,
    // Pre-SMP contract: page-table mutation remains single-context until SMP VM ownership split.
    _not_send_sync: PhantomData<*mut ()>,
}
static_assertions::assert_not_impl_any!(PageTable: Send, Sync);

impl PageTable {
    /// Creates an empty Sv39 page table with a fresh root page — refused when no frame or no heap
    /// is left for it (ADR-0091).
    pub fn new() -> Result<Self, MapError> {
        let mut owned = Vec::new();
        owned.try_reserve(1).map_err(|_| MapError::OutOfMemory)?;
        let root = Self::alloc_page()?;
        owned.push(root);
        Ok(Self { root, owned, retired: Vec::new(), _not_send_sync: PhantomData })
    }

    /// Returns the physical page number of the root page suitable for SATP.
    pub fn root_ppn(&self) -> usize {
        crate::phys::virt_to_phys(self.root.as_ptr() as usize) / PAGE_SIZE
    }

    /// Returns page-table pages owned by this address space.
    #[must_use]
    pub fn allocated_pages(&self) -> usize {
        self.owned.len()
    }

    /// Returns global heap-backed page-table allocation counters.
    #[must_use]
    pub fn allocation_stats() -> PageTableAllocationStats {
        PageTableAllocationStats {
            live: PT_PAGES_LIVE.load(Ordering::Relaxed),
            total: PT_PAGES_TOTAL.load(Ordering::Relaxed),
            peak: PT_PAGES_PEAK.load(Ordering::Relaxed),
        }
    }

    /// Looks up the entry mapped at `va` if it exists.
    pub fn lookup(&self, va: usize) -> Option<usize> {
        if !va.is_multiple_of(PAGE_SIZE) || !is_canonical_sv39(va) {
            return None;
        }
        let indices = vpn_indices(va);
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { (*table.as_ptr()).entries[*index] };
            if entry & PageFlags::VALID.bits() == 0 {
                return None;
            }
            let is_leaf = entry & LEAF_PERMS.bits() != 0;
            if is_leaf {
                return Some(entry);
            }
            if level == indices.len() - 1 {
                return None;
            }
            let next = table_at(entry);
            table = NonNull::new(next)?;
        }
        None
    }

    /// Translates an arbitrary virtual address to a physical address if mapped.
    pub fn translate(&self, va: usize) -> Option<usize> {
        if !is_canonical_sv39(va) {
            return None;
        }
        let indices = vpn_indices(va);
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { (*table.as_ptr()).entries[*index] };
            if entry & PageFlags::VALID.bits() == 0 {
                return None;
            }
            let is_leaf = entry & LEAF_PERMS.bits() != 0;
            if is_leaf {
                let ppn = entry >> 10;
                let page_shift = 12 + (2 - level) * 9;
                let page_size = 1usize << page_shift;
                let phys_base = (ppn << 12) & !(page_size - 1);
                let offset = va & (page_size - 1);
                return Some(phys_base | offset);
            }
            let next = table_at(entry);
            table = NonNull::new(next)?;
        }
        None
    }

    /// Returns the leaf flags for the mapping at `va`.
    pub fn leaf_flags(&self, va: usize) -> Result<PageFlags, MapError> {
        if !va.is_multiple_of(PAGE_SIZE) || !is_canonical_sv39(va) {
            return Err(MapError::OutOfRange);
        }
        let indices = vpn_indices(va);
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { (*table.as_ptr()).entries[*index] };
            if entry & PageFlags::VALID.bits() == 0 {
                return Err(MapError::OutOfRange);
            }
            let is_leaf = entry & LEAF_PERMS.bits() != 0;
            if is_leaf {
                let flags = PageFlags::from_bits_truncate(entry & 0x3FF);
                return Ok(flags);
            }
            if level == indices.len() - 1 {
                return Err(MapError::OutOfRange);
            }
            let next = table_at(entry);
            table = NonNull::new(next).ok_or(MapError::OutOfRange)?;
        }
        Err(MapError::OutOfRange)
    }

    /// Names the occupant when a map is refused as [`MapError::Overlap`]
    /// (TASK-0309). Error path only — never on the map hot path.
    ///
    /// `Overlap` has two distinct causes (an existing 4 KiB leaf, or a
    /// superpage covering the VA from an intermediate level) and by the time
    /// the refusal reaches a service it has collapsed into a bare EINVAL. A
    /// service can say *my* address and *my* offset; only the kernel can say
    /// what is ALREADY THERE — so it must be the one to say it.
    fn trace_overlap(kind: &str, level: usize, va: usize, pa: usize, entry: usize) {
        log_error!(
            target: "pt",
            "PT-OVERLAP kind={} level={} va=0x{:x} want_pa=0x{:x} occupant_pa=0x{:x} occupant_flags=0x{:x}",
            kind,
            level,
            va,
            pa,
            (entry >> 10) << 12,
            entry & 0x3ff
        );
    }

    /// Installs a 4 KiB mapping from `va` to `pa` using `flags`.
    pub fn map(&mut self, va: usize, pa: usize, flags: PageFlags) -> Result<(), MapError> {
        if !va.is_multiple_of(PAGE_SIZE) || !pa.is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        if !is_canonical_sv39(va) {
            return Err(MapError::OutOfRange);
        }
        if flags.intersection(LEAF_PERMS).is_empty() || !flags.contains(PageFlags::VALID) {
            return Err(MapError::InvalidFlags);
        }
        if flags.contains(PageFlags::WRITE) && flags.contains(PageFlags::EXECUTE) {
            return Err(MapError::PermissionDenied);
        }

        let indices = vpn_indices(va);
        let mut effective_flags = flags | PageFlags::ACCESSED;
        if flags.contains(PageFlags::WRITE) {
            effective_flags |= PageFlags::DIRTY;
        }
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { &mut (*table.as_ptr()).entries[*index] };
            if level == indices.len() - 1 {
                if *entry & PageFlags::VALID.bits() != 0 {
                    // TASK-0309: `Overlap` has two causes and userspace cannot
                    // tell them apart — every kernel map failure reaches an app
                    // as EINVAL. Name the occupant here so a boot log can, at
                    // least, say WHO is already at this address.
                    Self::trace_overlap("leaf", level, va, pa, *entry);
                    return Err(MapError::Overlap);
                }
                let ppn = pa / PAGE_SIZE;
                *entry = (ppn << 10) | effective_flags.bits();
                return Ok(());
            }

            if *entry & PageFlags::VALID.bits() != 0 {
                if *entry & LEAF_PERMS.bits() != 0 {
                    // A SUPERPAGE covers this VA: the walk hit leaf permissions
                    // on an intermediate level.
                    Self::trace_overlap("superpage", level, va, pa, *entry);
                    return Err(MapError::Overlap);
                }
                let next = table_at(*entry);
                table = NonNull::new(next).ok_or(MapError::OutOfRange)?;
                continue;
            }

            table = self.link_table(entry)?;
        }
        Ok(())
    }

    /// Clears the leaf covering `va` and returns the size it mapped
    /// (4 KiB or 2 MiB). The FIRST unmap primitive this kernel has had —
    /// the module header advertised one for months while the code could
    /// only destroy whole address spaces (RFC-0085).
    ///
    /// Alignment: `va` must be page-aligned; a 2 MiB leaf additionally
    /// requires `va` to be superpage-aligned (v1 unmaps exactly what was
    /// mapped — no splitting). An intermediate table this empties stays linked
    /// here; the unmap's executor retires it ([`Self::retire_empty`]) and frees
    /// it after the shootdown ([`Self::free_retired`]).
    ///
    /// The caller owns TLB maintenance: this only edits the table.
    pub(crate) fn unmap_leaf(&mut self, va: usize) -> Result<usize, MapError> {
        if !va.is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        if !is_canonical_sv39(va) {
            return Err(MapError::OutOfRange);
        }
        let indices = vpn_indices(va);
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { &mut (*table.as_ptr()).entries[*index] };
            if *entry & PageFlags::VALID.bits() == 0 {
                return Err(MapError::NotMapped);
            }
            let is_leaf = *entry & LEAF_PERMS.bits() != 0;
            if is_leaf {
                // Level 1 = 2 MiB superpage, level 2 = 4 KiB page. A 1 GiB
                // leaf (level 0) is never installed for user mappings.
                let size = match level {
                    1 => HUGE_PAGE_SIZE_2M,
                    2 => PAGE_SIZE,
                    _ => return Err(MapError::NotMapped),
                };
                if size == HUGE_PAGE_SIZE_2M && !va.is_multiple_of(HUGE_PAGE_SIZE_2M) {
                    // Asked to unmap mid-superpage: v1 has no splitting.
                    return Err(MapError::Unaligned);
                }
                *entry = 0;
                return Ok(size);
            }
            let next = table_at(*entry);
            table = NonNull::new(next).ok_or(MapError::OutOfRange)?;
        }
        Err(MapError::NotMapped)
    }

    /// Installs a 2 MiB Sv39 leaf mapping.
    pub(crate) fn map_2m(
        &mut self,
        va: usize,
        pa: usize,
        flags: PageFlags,
    ) -> Result<(), MapError> {
        if !va.is_multiple_of(HUGE_PAGE_SIZE_2M) || !pa.is_multiple_of(HUGE_PAGE_SIZE_2M) {
            return Err(MapError::Unaligned);
        }
        if !is_canonical_sv39(va) {
            return Err(MapError::OutOfRange);
        }
        if flags.intersection(LEAF_PERMS).is_empty() || !flags.contains(PageFlags::VALID) {
            return Err(MapError::InvalidFlags);
        }
        if flags.contains(PageFlags::WRITE) && flags.contains(PageFlags::EXECUTE) {
            return Err(MapError::PermissionDenied);
        }

        let indices = vpn_indices(va);
        let mut effective_flags = flags | PageFlags::ACCESSED;
        if flags.contains(PageFlags::WRITE) {
            effective_flags |= PageFlags::DIRTY;
        }
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { &mut (*table.as_ptr()).entries[*index] };
            if level == 1 {
                if *entry & PageFlags::VALID.bits() != 0 {
                    return Err(MapError::Overlap);
                }
                let ppn = pa / PAGE_SIZE;
                *entry = (ppn << 10) | effective_flags.bits();
                return Ok(());
            }

            if *entry & PageFlags::VALID.bits() != 0 {
                if *entry & LEAF_PERMS.bits() != 0 {
                    return Err(MapError::Overlap);
                }
                let next = table_at(*entry);
                table = NonNull::new(next).ok_or(MapError::OutOfRange)?;
                continue;
            }

            table = self.link_table(entry)?;
        }
        Err(MapError::OutOfRange)
    }

    /// Updates the leaf flags at `va` by OR-ing with `set`.
    /// Returns `OutOfRange` if no mapping exists at `va`.
    pub fn set_leaf_flags(&mut self, va: usize, set: PageFlags) -> Result<(), MapError> {
        if !va.is_multiple_of(PAGE_SIZE) || !is_canonical_sv39(va) {
            return Err(MapError::OutOfRange);
        }
        let indices = vpn_indices(va);
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { &mut (*table.as_ptr()).entries[*index] };
            if *entry & PageFlags::VALID.bits() == 0 {
                return Err(MapError::OutOfRange);
            }
            let is_leaf = *entry & LEAF_PERMS.bits() != 0;
            if level == indices.len() - 1 {
                if !is_leaf {
                    return Err(MapError::OutOfRange);
                }
                let current_flags = *entry & 0x3FF; // low 10 bits are flags
                let new_flags = current_flags | set.bits();
                // Enforce W^X: do not permit WRITE+EXECUTE concurrently
                let w = (new_flags & PageFlags::WRITE.bits()) != 0;
                let x = (new_flags & PageFlags::EXECUTE.bits()) != 0;
                if w && x {
                    return Err(MapError::PermissionDenied);
                }
                let ppn_part = *entry & !0x3FF; // keep PPN bits intact
                *entry = ppn_part | new_flags;
                return Ok(());
            }
            if is_leaf {
                return Err(MapError::OutOfRange);
            }
            let next = table_at(*entry);
            table = NonNull::new(next).ok_or(MapError::OutOfRange)?;
        }
        Err(MapError::OutOfRange)
    }

    /// Updates the leaf flags at `va` by clearing `clear` and setting `set` bits.
    pub fn update_leaf_flags(
        &mut self,
        va: usize,
        clear: PageFlags,
        set: PageFlags,
    ) -> Result<(), MapError> {
        if !va.is_multiple_of(PAGE_SIZE) || !is_canonical_sv39(va) {
            return Err(MapError::OutOfRange);
        }
        let indices = vpn_indices(va);
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { &mut (*table.as_ptr()).entries[*index] };
            if *entry & PageFlags::VALID.bits() == 0 {
                return Err(MapError::OutOfRange);
            }
            let is_leaf = *entry & LEAF_PERMS.bits() != 0;
            if level == indices.len() - 1 {
                if !is_leaf {
                    return Err(MapError::OutOfRange);
                }
                let current_flags = *entry & 0x3FF;
                let new_flags = (current_flags & !clear.bits()) | set.bits();
                // Enforce W^X: do not permit WRITE+EXECUTE concurrently
                let w = (new_flags & PageFlags::WRITE.bits()) != 0;
                let x = (new_flags & PageFlags::EXECUTE.bits()) != 0;
                if w && x {
                    return Err(MapError::PermissionDenied);
                }
                let ppn_part = *entry & !0x3FF;
                *entry = ppn_part | new_flags;
                return Ok(());
            }
            if is_leaf {
                return Err(MapError::OutOfRange);
            }
            let next = table_at(*entry);
            table = NonNull::new(next).ok_or(MapError::OutOfRange)?;
        }
        Err(MapError::OutOfRange)
    }

    /// UNSAFE: Updates leaf flags at `va` by OR-ing with `set` bits without
    /// enforcing W^X. Intended for early kernel bring-up when kernel stack and
    /// text may overlap in the same page and we must temporarily allow RWX.
    pub unsafe fn set_leaf_flags_unchecked(
        &mut self,
        va: usize,
        set: PageFlags,
    ) -> Result<(), MapError> {
        if !va.is_multiple_of(PAGE_SIZE) || !is_canonical_sv39(va) {
            return Err(MapError::OutOfRange);
        }
        let indices = vpn_indices(va);
        let mut table = self.root;
        for (level, index) in indices.iter().enumerate() {
            let entry = unsafe { &mut (*table.as_ptr()).entries[*index] };
            if *entry & PageFlags::VALID.bits() == 0 {
                return Err(MapError::OutOfRange);
            }
            let is_leaf = *entry & LEAF_PERMS.bits() != 0;
            if level == indices.len() - 1 {
                if !is_leaf {
                    return Err(MapError::OutOfRange);
                }
                let current_flags = *entry & 0x3FF;
                let new_flags = current_flags | set.bits();
                let ppn_part = *entry & !0x3FF;
                *entry = ppn_part | new_flags;
                return Ok(());
            }
            if is_leaf {
                return Err(MapError::OutOfRange);
            }
            let next = table_at(*entry);
            table = NonNull::new(next).ok_or(MapError::OutOfRange)?;
        }
        Err(MapError::OutOfRange)
    }

    /// A zeroed table page from the pool, through the direct map; an empty pool is
    /// [`MapError::OutOfMemory`] (ADR-0091), never a panic.
    fn alloc_page() -> Result<NonNull<PageTablePage>, MapError> {
        let block = crate::mm::frame_pool::alloc(0).map_err(|_| MapError::OutOfMemory)?;
        let ptr = crate::phys::phys_to_virt(block.base as usize) as *mut PageTablePage;
        // SAFETY: a frame nobody else owns, page-aligned and page-sized.
        unsafe { core::ptr::write_bytes(ptr as *mut u8, 0, PAGE_SIZE) };
        record_page_alloc();
        Ok(NonNull::new(ptr).expect("a frame is never at PA 0"))
    }

    /// Links a fresh table page into `entry` and records it as owned — the frame and the
    /// record are both taken before the entry changes, so a refusal leaves the table as it was.
    fn link_table(&mut self, entry: &mut usize) -> Result<NonNull<PageTablePage>, MapError> {
        self.owned.try_reserve(1).map_err(|_| MapError::OutOfMemory)?;
        let next = Self::alloc_page()?;
        self.owned.push(next);
        let ppn = crate::phys::virt_to_phys(next.as_ptr() as usize) / PAGE_SIZE;
        *entry = (ppn << 10) | PageFlags::VALID.bits();
        Ok(next)
    }
}

impl Drop for PageTable {
    fn drop(&mut self) {
        for page in self.owned.drain(..) {
            free_page(page);
        }
    }
}

/// Return a page-table frame to the pool (every pointer from `alloc_page`).
fn free_page(page: NonNull<PageTablePage>) {
    let base = crate::phys::virt_to_phys(page.as_ptr() as usize) as u64;
    crate::mm::frame_pool::free(crate::frames::Block { base, order: 0 });
    record_page_free();
}
fn record_page_alloc() {
    let live = PT_PAGES_LIVE.fetch_add(1, Ordering::Relaxed) + 1;
    PT_PAGES_TOTAL.fetch_add(1, Ordering::Relaxed);
    let mut peak = PT_PAGES_PEAK.load(Ordering::Relaxed);
    while live > peak {
        match PT_PAGES_PEAK.compare_exchange_weak(peak, live, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => break,
            Err(observed) => peak = observed,
        }
    }
}

fn record_page_free() {
    PT_PAGES_LIVE.fetch_sub(1, Ordering::Relaxed);
}

pub(super) const LEAF_PERMS: PageFlags =
    PageFlags::READ.union(PageFlags::WRITE).union(PageFlags::EXECUTE);

/// The next-level table an intermediate entry points at, through the direct
/// map (RFC-0098 C4): page tables hold physical addresses, the kernel does not.
fn table_at(entry: usize) -> *mut PageTablePage {
    crate::phys::phys_to_virt((entry >> 10) << 12) as *mut PageTablePage
}
/// Sv39 walk order: VPN2, VPN1, VPN0.
pub(super) fn vpn_indices(va: usize) -> [usize; 3] {
    [(va >> 30) & 0x1ff, (va >> 21) & 0x1ff, (va >> 12) & 0x1ff]
}

pub const fn is_canonical_sv39(va: usize) -> bool {
    let sign = (va >> 38) & 1;
    let upper = va >> 39;
    if sign == 0 {
        upper == 0
    } else {
        upper == usize::MAX >> 39
    }
}
