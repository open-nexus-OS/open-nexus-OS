// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: where the heap's bytes come from (TASK-0111 P0, ADR-0118) — the [`Carver`], which
//! carves blocks off the newest growth extent and asks its [`Source`] for the next one when a
//! request does not fit, and [`Direct`], the mappings a request of `grow::DIRECT_MIN` or more
//! gets for itself. It replaces the bump cursor over one 64 MiB region.
//!
//! The [`Source`] is the kernel on the device (`nexus_abi::anon_map` / `anon_unmap`) and a
//! fake with a limit on the host, so growth, refusal and giving back are proven without a
//! kernel.
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the unit tests below (host, over a fake source with a limit): a heap past
//!   64 MiB, the limit's refusal, the direct blocks, the parked tail
//! INVARIANTS:
//!   - The [`Carver`] lives under the heap's lock and is the extent table's one writer. Inside
//!     it the only call that leaves the process is [`Source::map`] for a growth extent.
//!   - A carve lies inside ONE extent and never in a mapped extent's header (its bitmap).
//!   - A refused growth changes nothing but the refusal count: cursor and end stay, so what
//!     is left of the newest extent still serves a smaller request.
//!   - The unused tail of an extent the cursor leaves is parked on the large list first.
//!   - [`Direct`] takes no lock and touches nothing but its counters.
//!
//! ADR: docs/adr/0118-a-process-pays-for-the-memory-objects-it-creates-an-apps-limit-is-a-fact-of-its-birth.md

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::extents::{Extents, Full, GROWTH_SLOTS};
use crate::freelist::{Refused, BLOCK_ALIGN};
use crate::grow;
use crate::large::LargeList;

/// Why memory was refused — the `why=` of the `alloc-fail` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// The process is at its memory limit.
    Limit,
    /// The machine's pool, or the address window, cannot hold it.
    Pool,
    /// The kernel refused for another reason (a table of the process is full).
    Table,
    /// The heap's own extent table is full.
    Slots,
}

impl Why {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Why::Limit => "limit",
            Why::Pool => "pool",
            Why::Table => "table",
            Why::Slots => "slots",
        }
    }
}

/// Where mappings come from.
pub(crate) trait Source {
    /// `len` bytes (a non-zero multiple of the page) of zero memory at a page-aligned address,
    /// readable and writable, the process's until [`Source::unmap`].
    fn map(&self, len: usize) -> Result<usize, Why>;

    /// Gives a mapping back; `false`: there is no such mapping (never mapped, or given back
    /// before) and nothing changed.
    ///
    /// # Safety
    /// Nothing references `[base, base + len)` any more.
    unsafe fn unmap(&self, base: usize, len: usize) -> bool;

    /// `(charged, limit)` of the process, in bytes — for the refusal's line. NEVER called
    /// under the heap's lock.
    fn figures(&self) -> (u64, u64);
}

/// A refused growth or mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) why: Why,
    /// The bytes last asked for: the smallest step that would have served the request.
    pub(crate) want: usize,
}

/// A refusal with the process's figures, read after the heap's lock was given up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) refusal: Refusal,
    pub(crate) charged: u64,
    pub(crate) limit: u64,
}

/// What the refusal's line says. Outside the heap's lock.
pub(crate) fn report<S: Source>(source: &S, refusal: Refusal) -> Report {
    let (charged, limit) = source.figures();
    Report { refusal, charged, limit }
}

/// The cursor over the newest growth extent, and the heap's totals. Under the heap's lock.
pub(crate) struct Carver<S> {
    source: S,
    cursor: usize,
    end: usize,
    /// Bytes of every growth extent, extent 0 included.
    total: usize,
    /// Bytes carved (alignment padding included) — monotone.
    taken: usize,
    /// Growths refused.
    refused: usize,
}

impl<S: Source> Carver<S> {
    pub(crate) const fn new(source: S) -> Self {
        Self { source, cursor: 0, end: 0, total: 0, taken: 0, refused: 0 }
    }

    /// Extent 0: memory the process has from its start, and its bitmap.
    ///
    /// # Safety
    /// [`Extents::register`]'s, for an extent without a reserved prefix; `[base, base + len)`
    /// is this heap's alone for the life of the process.
    pub(crate) unsafe fn first(
        &mut self,
        extents: &Extents,
        base: usize,
        len: usize,
        bits: *mut AtomicU64,
    ) -> Result<(), Full> {
        // SAFETY: the caller's contract.
        unsafe { extents.register(base, len, bits, 0) }?;
        (self.cursor, self.end, self.total) = (base, base + len, len);
        Ok(())
    }

    /// Bytes carved since the start.
    pub(crate) fn taken(&self) -> usize {
        self.taken
    }

    /// Bytes of every growth extent.
    pub(crate) fn total(&self) -> usize {
        self.total
    }

    /// Growths refused since the start.
    pub(crate) fn refused(&self) -> usize {
        self.refused
    }

    /// `size` bytes aligned to `align` off the newest extent, when they fit.
    fn fit(&mut self, size: usize, align: usize) -> Option<usize> {
        let mask = align.saturating_sub(1);
        let aligned = self.cursor.checked_add(mask)? & !mask;
        let next = aligned.checked_add(size)?;
        if next > self.end {
            return None;
        }
        self.taken += next - self.cursor;
        self.cursor = next;
        Some(aligned)
    }

    fn refuse(&mut self, why: Why, want: usize) -> Refusal {
        self.refused += 1;
        Refusal { why, want }
    }

    /// `size` bytes aligned to `align` (a power of two): off the newest extent, or off a new
    /// one — the heap doubles (`crate::grow`), a refused step is halved down to the request's
    /// own. The tail the cursor leaves behind goes to `large`.
    pub(crate) fn carve(
        &mut self,
        extents: &Extents,
        large: &mut LargeList,
        size: usize,
        align: usize,
    ) -> Result<usize, Refusal> {
        if let Some(addr) = self.fit(size, align) {
            return Ok(addr);
        }
        let Some(need) = grow::need_len(size, align) else {
            return Err(self.refuse(Why::Pool, size));
        };
        if extents.count() >= GROWTH_SLOTS {
            return Err(self.refuse(Why::Slots, need));
        }
        let mut step = grow::first_step(need, self.total);
        let base = loop {
            match self.source.map(step) {
                Ok(base) => break base,
                Err(why @ (Why::Limit | Why::Pool)) => match grow::next_step(step, need) {
                    Some(next) => step = next,
                    None => return Err(self.refuse(why, step)),
                },
                Err(why) => return Err(self.refuse(why, step)),
            }
        };
        let header = grow::header_len(step);
        // SAFETY: this is the table's one writer (the heap's lock holds `self`). The
        // extent's first `step / 128` bytes are its bitmap: zero from the source,
        // page-aligned, never carved (the cursor starts behind them, and `register` sets
        // their own bits), alive as long as the extent — which is never given back. A fresh
        // mapping overlaps no other.
        if unsafe { extents.register(base, step, base as *mut AtomicU64, header) }.is_err() {
            // Not reached: the count was checked above and nobody else registers.
            // SAFETY: the mapping was just made and nothing references it.
            let _ = unsafe { self.source.unmap(base, step) };
            return Err(self.refuse(Why::Slots, step));
        }
        // What is left of the extent the cursor leaves is parked, not lost — on the grid, so
        // it can merge with the freed blocks before it.
        let tail = self.cursor.saturating_add(BLOCK_ALIGN - 1) & !(BLOCK_ALIGN - 1);
        let left = self.end.saturating_sub(tail) & !(BLOCK_ALIGN - 1);
        if left != 0 {
            // A list without a slot counts the bytes as lost; nothing else to do here.
            let _ = large.park(tail, left);
        }
        (self.cursor, self.end) = (base + header, base + step);
        self.total += step;
        match self.fit(size, align) {
            Some(addr) => Ok(addr),
            // Not reached: `need_len` sized the extent for this request.
            None => Err(self.refuse(Why::Pool, step)),
        }
    }
}

/// The mappings large requests get for themselves (`grow::direct_len`). No lock: counters only.
pub(crate) struct Direct {
    /// Bytes mapped now.
    live: AtomicUsize,
    /// Bytes ever mapped — monotone.
    ever: AtomicUsize,
    /// Mappings ever made.
    maps: AtomicUsize,
    /// Mappings refused.
    refused: AtomicUsize,
    /// Frees refused: the kernel knows no such mapping.
    refused_frees: AtomicUsize,
}

impl Direct {
    pub(crate) const fn new() -> Self {
        Self {
            live: AtomicUsize::new(0),
            ever: AtomicUsize::new(0),
            maps: AtomicUsize::new(0),
            refused: AtomicUsize::new(0),
            refused_frees: AtomicUsize::new(0),
        }
    }

    /// A mapping of `len` bytes (a `grow::direct_len`): fresh, zero, untouched.
    pub(crate) fn map<S: Source>(&self, source: &S, len: usize) -> Result<usize, Refusal> {
        match source.map(len) {
            Ok(addr) => {
                self.live.fetch_add(len, Ordering::Relaxed);
                self.ever.fetch_add(len, Ordering::Relaxed);
                self.maps.fetch_add(1, Ordering::Relaxed);
                Ok(addr)
            }
            Err(why) => {
                self.refused.fetch_add(1, Ordering::Relaxed);
                Err(Refusal { why, want: len })
            }
        }
    }

    /// The free of a direct block: its mapping goes back at once. Refused — counted, nothing
    /// changed — when there is no such mapping: a double free, or a block never mapped. The
    /// source's own table is the guard; this side keeps none.
    ///
    /// # Safety
    /// [`Source::unmap`]'s.
    pub(crate) unsafe fn unmap<S: Source>(
        &self,
        source: &S,
        addr: usize,
        len: usize,
    ) -> Result<(), Refused> {
        // SAFETY: the caller's contract.
        if unsafe { source.unmap(addr, len) } {
            self.live.fetch_sub(len, Ordering::Relaxed);
            Ok(())
        } else {
            self.refused_frees.fetch_add(1, Ordering::Relaxed);
            Err(Refused::Unmapped)
        }
    }

    /// Bytes mapped now.
    pub(crate) fn live(&self) -> usize {
        self.live.load(Ordering::Relaxed)
    }

    /// Bytes ever mapped.
    pub(crate) fn ever(&self) -> usize {
        self.ever.load(Ordering::Relaxed)
    }

    /// Mappings ever made.
    pub(crate) fn maps(&self) -> usize {
        self.maps.load(Ordering::Relaxed)
    }

    /// Mappings refused.
    pub(crate) fn refused(&self) -> usize {
        self.refused.load(Ordering::Relaxed)
    }

    /// Frees refused.
    pub(crate) fn refused_frees(&self) -> usize {
        self.refused_frees.load(Ordering::Relaxed)
    }
}

/// `alloc_zeroed`'s write: everything this allocator hands out may be REUSED memory — the
/// arena's frame from two frames ago, a freed block's old bytes or its poison — so it is
/// zeroed, a fresh carve included. Except a `fresh` direct block: its pages are the kernel's
/// lazy zero pages, and a write would commit every one of them for nothing.
///
/// # Safety
/// `addr` was just handed out for at least `size` bytes.
pub(crate) unsafe fn zero_unless_fresh(addr: usize, size: usize, fresh: bool) {
    if !fresh {
        // SAFETY: the caller's contract.
        unsafe { core::ptr::write_bytes(addr as *mut u8, 0, size) };
    }
}

#[cfg(test)]
#[path = "carve_fake.rs"]
mod fake;

#[cfg(test)]
mod tests {
    use super::fake::{Fake, Heap};
    use super::*;
    use crate::grow::{direct_len, DIRECT_MIN, FIRST_EXTENT, PAGE};

    const MIB: usize = 1 << 20;

    /// THE property of the task: a heap is not 64 MiB. It grows by doubling to whatever its
    /// use asks for, every block inside one extent and none in another's; freed, the blocks
    /// serve the same requests again with no further growth; and a direct block's bytes go
    /// back to the kernel at its free.
    #[test]
    fn a_heap_grows_past_64_mib_and_gives_back() {
        const BLOCK: usize = 512 * 1024;
        const BLOCKS: usize = 160;
        let fake = Fake::new(usize::MAX);
        let mut heap = Heap::new(&fake);
        let mut blocks: Vec<usize> =
            (0..BLOCKS).map(|_| heap.alloc(BLOCK, 16).expect("the heap grows")).collect();
        assert!(heap.carver.total() > 64 * MIB, "total {:#x}", heap.carver.total());
        assert_eq!(heap.carver.taken(), BLOCKS * BLOCK);
        let extents = heap.scratch.extents.count();
        // 1 MiB of `.bss`, then 1, 2, 4, … MiB: eight extents hold 128 MiB.
        assert_eq!((extents, heap.carver.total()), (8, 128 * MIB));
        assert_eq!(fake.census(), (7, 7), "one mapping per growth, none refused");
        blocks.sort_unstable();
        for pair in blocks.windows(2) {
            assert!(pair[0] + BLOCK <= pair[1], "two blocks share bytes");
        }
        for &addr in &blocks {
            assert!(heap.scratch.extents.holds(addr, BLOCK), "{addr:#x} spans extents");
            // SAFETY: the block is handed out to this test.
            unsafe { core::ptr::write(addr as *mut u64, addr as u64) };
        }
        // Freed, the blocks merge inside their extents and serve the next round: no growth.
        for &addr in &blocks {
            heap.free(addr, BLOCK, 16).expect("freed");
        }
        assert_eq!(heap.large.lost(), 0, "a block or a tail found no slot");
        let again: Vec<usize> =
            (0..BLOCKS).map(|_| heap.alloc(BLOCK, 16).expect("reused")).collect();
        assert_eq!((heap.scratch.extents.count(), heap.carver.total()), (extents, 128 * MIB));
        assert_eq!(heap.carver.taken(), BLOCKS * BLOCK, "the second round carved nothing");
        assert_eq!(again.len(), BLOCKS);
        // A direct block: charged while it lives, given back to the kernel at its free.
        let before = fake.charged();
        let big = heap.alloc(8 * MIB, 16).expect("mapped");
        assert_eq!(fake.charged(), before + 8 * MIB as u64);
        heap.free(big, 8 * MIB, 16).expect("unmapped");
        assert_eq!(fake.charged(), before, "given back");
        assert_eq!(heap.scratch.extents.count(), extents, "a direct block takes no slot");
    }

    /// At the limit an allocation fails — it does not kill: the refusal names the smallest
    /// step that would have served, the process's charge and its limit; the heap is as it
    /// was, and a smaller request is still served.
    #[test]
    fn test_reject_growth_past_the_limit() {
        const BLOCK: usize = 256 * 1024;
        let fake = Fake::new(4 * MIB);
        let mut heap = Heap::new(&fake);
        let mut held = Vec::new();
        let refusal = loop {
            match heap.alloc(BLOCK, 16) {
                Ok(addr) => held.push(addr),
                Err(refusal) => break refusal,
            }
            assert!(held.len() < 64, "the limit never refused");
        };
        // 1 MiB of `.bss`, then 1 and 2 MiB; 4 refused, 2 refused, 1 granted: the limit is
        // used to the byte, each grant taking more than half of what was left.
        assert_eq!(refusal, Refusal { why: Why::Limit, want: FIRST_EXTENT });
        let said = report(&&fake, refusal);
        assert_eq!((said.charged, said.limit), (4 * MIB as u64, 4 * MIB as u64));
        assert!(said.charged + said.refusal.want as u64 > said.limit);
        assert_eq!((heap.scratch.extents.count(), heap.carver.total()), (4, 5 * MIB));
        assert_eq!(heap.carver.refused(), 1);
        assert_eq!(said.refusal.why.name(), "limit");
        // The heap is usable: the same request fails again and changes nothing …
        let (taken, mappings) = (heap.carver.taken(), fake.census().0);
        assert_eq!(heap.alloc(BLOCK, 16), Err(refusal));
        assert_eq!((heap.carver.taken(), fake.census().0), (taken, mappings));
        // … a smaller one is served from a parked tail, a class block from what the newest
        // extent has left, and a freed block serves the request that was refused.
        let small = heap.alloc(64 * 1024, 16).expect("a smaller request is still served");
        assert!(heap.scratch.extents.holds(small, 64 * 1024));
        heap.alloc(64, 8).expect("a class block");
        heap.free(held[0], BLOCK, 16).expect("freed");
        assert_eq!(heap.alloc(BLOCK, 16), Ok(held[0]));
        // A direct block is refused by the same limit, by name, and counted.
        let direct = heap.alloc(2 * MIB, 16).expect_err("over the limit");
        assert_eq!(direct, Refusal { why: Why::Limit, want: 2 * MIB });
        assert_eq!((heap.direct.refused(), heap.direct.maps()), (1, 0));
    }

    /// A refusal that is not about memory is not retried smaller, and a full extent table
    /// refuses growth by name — while a direct block, which takes no slot, is still served.
    #[test]
    fn test_reject_growth_when_the_table_or_the_slots_are_full() {
        let mut fake = Fake::new(usize::MAX);
        fake.table_full = true;
        let mut heap = Heap::new(&fake);
        let refusal = heap.alloc(2 * FIRST_EXTENT - PAGE, 8192).expect_err("the kernel's table");
        assert_eq!(refusal.why, Why::Table);
        assert_eq!(fake.census(), (0, 1), "one call, no halving");
        assert_eq!(Why::Table.name(), "table");

        let fake = Fake::new(usize::MAX);
        let mut heap = Heap::new(&fake);
        let filler = heap.scratch.memory(GROWTH_SLOTS * 64);
        for slot in 1..GROWTH_SLOTS {
            heap.scratch.register(filler + slot * 64, 64).expect("a slot is free");
        }
        heap.alloc(64, 8).expect("extent 0 serves");
        let refusal = heap.alloc(DIRECT_MIN - 16, 16).expect_err("no slot");
        assert_eq!((refusal.why, refusal.why.name()), (Why::Slots, "slots"));
        assert_eq!(fake.census(), (0, 0), "the kernel is not asked for what has no slot");
        let big = heap.alloc(DIRECT_MIN, 16).expect("a direct block needs no slot");
        heap.free(big, DIRECT_MIN, 16).expect("unmapped");
        assert_eq!(Why::Pool.name(), "pool");
    }

    #[test]
    fn a_direct_block_is_unmapped_at_its_free() {
        let fake = Fake::new(usize::MAX);
        let mut heap = Heap::new(&fake);
        let size = 3 * MIB - 100;
        let addr = heap.alloc(size, 4096).expect("mapped");
        assert_eq!(addr % PAGE, 0);
        assert_eq!(fake.census().0, 1);
        assert_eq!(
            (heap.direct.live(), heap.direct.ever(), heap.direct.maps()),
            (3 * MIB, 3 * MIB, 1)
        );
        // The heap's own state did not move: no carve, no extent, nothing parked.
        assert_eq!((heap.carver.taken(), heap.scratch.extents.count()), (0, 1));
        heap.free(addr, size, 4096).expect("unmapped");
        assert_eq!(fake.census().0, 0, "the mapping is gone with the free");
        assert_eq!((heap.direct.live(), heap.direct.ever(), heap.direct.maps()), (0, 3 * MIB, 1));
        assert_eq!(heap.large.free(), (0, 0), "a direct block never reaches the large list");
    }

    #[test]
    fn test_reject_a_double_free_of_a_direct_block() {
        let fake = Fake::new(usize::MAX);
        let mut heap = Heap::new(&fake);
        let (a, b) = (heap.alloc(2 * MIB, 16).expect("a"), heap.alloc(2 * MIB, 16).expect("b"));
        heap.free(a, 2 * MIB, 16).expect("the first free");
        assert_eq!(heap.free(a, 2 * MIB, 16), Err(Refused::Unmapped));
        // A block that was never mapped, and one freed with another length, are refused too.
        assert_eq!(heap.free(PAGE, 2 * MIB, 16), Err(Refused::Unmapped));
        assert_eq!(heap.free(b, 4 * MIB, 16), Err(Refused::Unmapped));
        assert_eq!((heap.direct.refused_frees(), heap.direct.live()), (3, 2 * MIB));
        assert_eq!(fake.census().0, 1, "the other block is untouched");
        heap.free(b, 2 * MIB, 16).expect("its own free");
    }

    /// `alloc_zeroed` does not write a fresh direct block: its pages are the kernel's lazy
    /// zero pages, and a write would commit every one. The fake's fresh memory carries a mark
    /// instead of zeros, so a write shows.
    #[test]
    fn a_zeroed_direct_block_is_not_written() {
        let mut fake = Fake::new(usize::MAX);
        fake.fill = 0xA5;
        let direct = Direct::new();
        let len = direct_len(DIRECT_MIN + 1, 16).expect("direct");
        let addr = direct.map(&&fake, len).expect("mapped");
        // SAFETY: `len` bytes mapped to this test.
        let bytes = || unsafe { core::slice::from_raw_parts(addr as *const u8, len) };
        // SAFETY: handed out for `len` bytes.
        unsafe { zero_unless_fresh(addr, len, true) };
        assert!(bytes().iter().all(|&b| b == 0xA5), "a fresh direct block was written");
        // Anything else is reused memory and is zeroed.
        // SAFETY: as above.
        unsafe { zero_unless_fresh(addr, len, false) };
        assert!(bytes().iter().all(|&b| b == 0));
        // SAFETY: nothing references the block any more.
        unsafe { direct.unmap(&&fake, addr, len) }.expect("unmapped");
    }

    #[test]
    fn the_tail_of_a_full_extent_is_parked_not_lost() {
        const BLOCK: usize = 600 * 1024;
        let fake = Fake::new(usize::MAX);
        let mut heap = Heap::new(&fake);
        let first = heap.alloc(BLOCK, 16).expect("from extent 0");
        // The second does not fit what extent 0 has left: the heap grows, and the rest of
        // extent 0 goes to the large list before the cursor moves on.
        let second = heap.alloc(BLOCK, 16).expect("from a new extent");
        let tail = FIRST_EXTENT - BLOCK;
        assert_eq!(heap.scratch.extents.count(), 2);
        assert_eq!(heap.large.free(), (1, tail));
        assert!(!heap.scratch.extents.holds(first, FIRST_EXTENT + 16), "extents do not join");
        // The new extent's first block lies behind its header, which is never handed out.
        let (base, len) = fake.first();
        assert_eq!(second, base + len / 128);
        assert_eq!(heap.scratch.extents.claim(base), Err(Refused::Twice), "the header's bit");
        // A request the tail holds is served from it — extent 0's bytes — with no growth.
        let third = heap.alloc(400 * 1024, 16).expect("from the parked tail");
        assert_eq!(third, first + BLOCK);
        assert_eq!((heap.scratch.extents.count(), fake.census().1), (2, 1));
        // A refused growth parks nothing: the tail stays the cursor's.
        let limited = Fake::new(0);
        let mut heap = Heap::new(&limited);
        heap.alloc(BLOCK, 16).expect("from extent 0");
        heap.alloc(BLOCK, 16).expect_err("no growth");
        assert_eq!(heap.large.free(), (0, 0));
        heap.alloc(tail, 16).expect("the whole tail is still the cursor's");
    }
}
