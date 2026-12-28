// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the heap's growth extents and their bitmaps (TASK-0111 P0, ADR-0118) — the table
//! that answers "which extent is this address in, and which bit is its block's" WITHOUT the
//! heap's lock. It replaces the one bitmap over the one 64 MiB region.
//!
//! The heap is extent 0 (1 MiB of `.bss`) plus every extent it grew by (`crate::carve`); each
//! has a bitmap with one ATOMIC bit per [`BLOCK_ALIGN`] bytes. A block's bit is set exactly
//! while the block is not handed out — parked in a thread's magazine (`crate::magazine`) or on
//! a central list (`crate::freelist`). A free claims the bit first, so a second free of the
//! block is refused whichever thread comes second, in whichever extent — its link would close
//! a list on itself and hand the block to two owners — and counted.
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the unit tests below (host threads, miri)
//! INVARIANTS:
//!   - ONE writer ([`Extents::register`], under the heap's lock) fills a slot completely and
//!     only then stores `count` (`Release`); a reader loads `count` (`Acquire`) and looks at
//!     `0..count` only. A published slot never changes: a growth extent is never unmapped.
//!   - Extents do not overlap, so an address has at most one bit.
//!   - The bits of a reserved prefix (a mapped extent's own bitmap) are set at registration:
//!     never handed out, and a free of an address inside it is refused as a double free.
//!
//! ADR: docs/adr/0118-a-process-pays-for-the-memory-objects-it-creates-an-apps-limit-is-a-fact-of-its-birth.md

use core::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use crate::freelist::{Refused, BLOCK_ALIGN};

/// Growth extents a heap has at most: doubling from 1 MiB reaches the whole user window in
/// half of them (asserted in `crate::grow`); the other half is for steps halved at a limit.
pub(crate) const GROWTH_SLOTS: usize = 48;

/// Bitmap words an extent of `len` bytes needs.
pub(crate) const fn words_for(len: usize) -> usize {
    len.div_ceil(BLOCK_ALIGN * 64)
}

/// The table is full: the extent was not registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Full;

/// One growth extent. Written once, before `count` names it.
struct Slot {
    /// The [`BLOCK_ALIGN`] grid line at or below the extent's first byte.
    base: AtomicUsize,
    /// Bytes from `base` to the end of the extent's last whole grid unit.
    span: AtomicUsize,
    /// One bit per grid unit of `span`.
    bits: AtomicPtr<AtomicU64>,
}

impl Slot {
    const fn empty() -> Self {
        Self {
            base: AtomicUsize::new(0),
            span: AtomicUsize::new(0),
            bits: AtomicPtr::new(core::ptr::null_mut()),
        }
    }

    /// `addr`'s offset from the extent's grid base, when it lies inside.
    #[inline]
    fn offset_of(&self, addr: usize) -> Option<usize> {
        let offset = addr.wrapping_sub(self.base.load(Ordering::Relaxed));
        (offset < self.span.load(Ordering::Relaxed)).then_some(offset)
    }
}

/// The heap's growth extents. Read by every thread without a lock.
pub(crate) struct Extents {
    count: AtomicUsize,
    slots: [Slot; GROWTH_SLOTS],
    /// Frees refused: a double free, or a block that is in no extent.
    refused: AtomicUsize,
}

impl Extents {
    pub(crate) const fn empty() -> Self {
        Self {
            count: AtomicUsize::new(0),
            slots: [const { Slot::empty() }; GROWTH_SLOTS],
            refused: AtomicUsize::new(0),
        }
    }

    /// Extents registered.
    pub(crate) fn count(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    /// The heap grew by `[base, base + len)`, whose first `reserved` bytes are never handed
    /// out (a mapped extent's own bitmap). Blocks sit on the ABSOLUTE [`BLOCK_ALIGN`] grid the
    /// carver carves on, and an extent's first byte need not (extent 0 is a byte array; QEMU,
    /// 6b-3: fourteen services refused every free as "not the heap's"): the bitmap starts at
    /// the grid line at or below `base`.
    ///
    /// # Safety
    /// - The caller is the table's ONE writer (the heap's lock).
    /// - `bits` points at [`words_for`]`(len)` words that are zero, that live as long as this
    ///   table is used, and that nothing else writes.
    /// - The extent overlaps no registered one and is never given back.
    pub(crate) unsafe fn register(
        &self,
        base: usize,
        len: usize,
        bits: *mut AtomicU64,
        reserved: usize,
    ) -> Result<(), Full> {
        let index = self.count.load(Ordering::Relaxed);
        let slot = self.slots.get(index).ok_or(Full)?;
        let grid = base & !(BLOCK_ALIGN - 1);
        let units = (base + len - grid) / BLOCK_ALIGN;
        let held = (base + reserved - grid).div_ceil(BLOCK_ALIGN).min(units);
        for unit in (0..held).step_by(64) {
            let rest = held - unit;
            let mask = if rest >= 64 { u64::MAX } else { (1 << rest) - 1 };
            // SAFETY: `unit < units`, so the word is one of the `words_for(len)` the caller
            // vouches for (`units <= len / BLOCK_ALIGN` — a grid shift only shortens them).
            unsafe { &*bits.add(unit / 64) }.store(mask, Ordering::Relaxed);
        }
        slot.base.store(grid, Ordering::Relaxed);
        slot.span.store(units * BLOCK_ALIGN, Ordering::Relaxed);
        slot.bits.store(bits, Ordering::Relaxed);
        // The slot is complete: publish it. Everything above is ordered before this store.
        self.count.store(index + 1, Ordering::Release);
        Ok(())
    }

    /// The slot `addr` lies in and its offset from that slot's grid base. `near` is the
    /// caller's memory of where its last address was found — any value is safe, a right one
    /// saves the scan — and is left naming the slot of this one.
    fn find(&self, addr: usize, near: &mut usize) -> Option<(&Slot, usize)> {
        let count = self.count.load(Ordering::Acquire).min(GROWTH_SLOTS);
        // A thread's frees and allocations mostly stay in one extent: its last one first.
        if let Some(slot) = self.slots[..count].get(*near) {
            if let Some(offset) = slot.offset_of(addr) {
                return Some((slot, offset));
            }
        }
        // Then newest first: the heap doubles, so the newest extent holds half of its bytes.
        for (index, slot) in self.slots[..count].iter().enumerate().rev() {
            if let Some(offset) = slot.offset_of(addr) {
                *near = index;
                return Some((slot, offset));
            }
        }
        None
    }

    /// The word and bit of the block at `addr`, when it is a block of one of the extents.
    fn bit(&self, addr: usize, near: &mut usize) -> Option<(&AtomicU64, u64)> {
        let (slot, offset) = self.find(addr, near)?;
        if offset % BLOCK_ALIGN != 0 {
            return None;
        }
        let unit = offset / BLOCK_ALIGN;
        // SAFETY: the slot was published complete and never changes; `offset` is below its
        // `span`, so the word is inside the bitmap `register`'s caller vouched for.
        Some((unsafe { &*slot.bits.load(Ordering::Relaxed).add(unit / 64) }, 1 << (unit % 64)))
    }

    /// Whether `[addr, addr + size)` lies inside ONE extent — what every carve must satisfy.
    pub(crate) fn holds(&self, addr: usize, size: usize) -> bool {
        self.find(addr, &mut 0).is_some_and(|(slot, offset)| {
            offset.checked_add(size).is_some_and(|end| end <= slot.span.load(Ordering::Relaxed))
        })
    }

    /// [`Extents::claim_near`] without a memory of the last extent.
    #[cfg(test)]
    pub(crate) fn claim(&self, addr: usize) -> Result<(), Refused> {
        self.claim_near(addr, &mut 0)
    }

    /// [`Extents::hand_out_near`] without a memory of the last extent.
    #[cfg(test)]
    pub(crate) fn hand_out(&self, addr: usize) {
        self.hand_out_near(addr, &mut 0);
    }

    /// A free claims the block at `addr`: from here on it is not handed out. Refused — nothing
    /// changed but the count — when it already is not (a double free, by this thread or any
    /// other: of two frees racing for one block exactly one is granted), or when the block is
    /// in no extent. `near`: the caller's own word, as [`Extents::find`] uses it.
    pub(crate) fn claim_near(&self, addr: usize, near: &mut usize) -> Result<(), Refused> {
        let Some((word, bit)) = self.bit(addr, near) else {
            self.refused.fetch_add(1, Ordering::Relaxed);
            return Err(Refused::Foreign);
        };
        // AcqRel: the granted claim is ordered after the hand-out that cleared the bit, and
        // whoever takes the block later (through a magazine or the locked central lists) is
        // ordered after it.
        if word.fetch_or(bit, Ordering::AcqRel) & bit != 0 {
            self.refused.fetch_add(1, Ordering::Relaxed);
            return Err(Refused::Twice);
        }
        Ok(())
    }

    /// An allocation hands the block at `addr` out — the last step before its caller owns it.
    pub(crate) fn hand_out_near(&self, addr: usize, near: &mut usize) {
        if let Some((word, bit)) = self.bit(addr, near) {
            word.fetch_and(!bit, Ordering::AcqRel);
        }
    }

    /// Frees refused since boot.
    pub(crate) fn refused(&self) -> usize {
        self.refused.load(Ordering::Relaxed)
    }

    /// Blocks not handed out, reserved prefixes included (the tests' census).
    #[cfg(test)]
    pub(crate) fn claimed(&self) -> usize {
        let mut claimed = 0;
        for slot in self.slots.iter().take(self.count()) {
            let bits = slot.bits.load(Ordering::Relaxed);
            for word in 0..(slot.span.load(Ordering::Relaxed) / BLOCK_ALIGN).div_ceil(64) {
                // SAFETY: as `bit`: inside the registered bitmap.
                claimed += unsafe { &*bits.add(word) }.load(Ordering::Acquire).count_ones();
            }
        }
        claimed as usize
    }
}

/// A scratch heap for the host tests: extents of plain memory, each with a bitmap of its own.
#[cfg(test)]
pub(crate) mod scratch {
    use super::*;

    /// Memory standing in for the heap's (and for its bitmaps), and the table over it.
    pub(crate) struct Scratch {
        pub(crate) extents: Extents,
        memory: Vec<(usize, std::alloc::Layout)>,
    }

    impl Scratch {
        pub(crate) fn empty() -> Self {
            Self { extents: Extents::empty(), memory: Vec::new() }
        }

        /// A scratch heap of one extent of `len` bytes; its base.
        pub(crate) fn one(len: usize) -> (Self, usize) {
            let mut scratch = Self::empty();
            let base = scratch.grow(len, 0).expect("the first slot");
            (scratch, base)
        }

        /// `len` bytes of 16-aligned zeroed memory, not registered; freed with the scratch.
        pub(crate) fn memory(&mut self, len: usize) -> usize {
            let layout = std::alloc::Layout::from_size_align(len.max(16), 16).expect("layout");
            // SAFETY: a non-zero layout; the block is freed in `Drop`.
            let base = unsafe { std::alloc::alloc_zeroed(layout) } as usize;
            assert_ne!(base, 0);
            self.memory.push((base, layout));
            base
        }

        /// Zeroed bitmap words for an extent of `len` bytes.
        pub(crate) fn bitmap(&mut self, len: usize) -> *mut AtomicU64 {
            self.memory(words_for(len) * 8) as *mut AtomicU64
        }

        /// Registers `[base, base + len)` with a fresh bitmap.
        pub(crate) fn register(&mut self, base: usize, len: usize) -> Result<(), Full> {
            let bits = self.bitmap(len);
            // SAFETY: the tests register from one thread; the bitmap is zero, sized for `len`
            // and lives as long as the table; the memory is this scratch heap's own.
            unsafe { self.extents.register(base, len, bits, 0) }
        }

        /// One more extent: `len` bytes, starting `skew` bytes off the grid. Its base.
        pub(crate) fn grow(&mut self, len: usize, skew: usize) -> Result<usize, Full> {
            let base = self.memory(len + BLOCK_ALIGN) + skew;
            self.register(base, len).map(|()| base)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            for &(base, layout) in &self.memory {
                // SAFETY: allocated in `memory` with this layout; the table over it ends here.
                unsafe { std::alloc::dealloc(base as *mut u8, layout) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::scratch::Scratch;
    use super::*;

    const LEN: usize = 8192;

    #[test]
    fn an_address_finds_its_extent_and_its_bit() {
        let mut heap = Scratch::empty();
        let bases: Vec<usize> = (0..3).map(|_| heap.grow(LEN, 0).expect("slot")).collect();
        assert_eq!(heap.extents.count(), 3);
        // The first and the last block of every extent have a bit of their own.
        for &base in &bases {
            for addr in [base, base + LEN - BLOCK_ALIGN] {
                heap.extents.claim(addr).expect("a block of the heap");
            }
        }
        assert_eq!(heap.extents.claimed(), 6);
        // Clearing one changes no other.
        heap.extents.hand_out(bases[1]);
        assert_eq!(heap.extents.claimed(), 5);
        assert_eq!(heap.extents.claim(bases[0]), Err(Refused::Twice));
        heap.extents.claim(bases[1]).expect("handed out, so free again");
        // A range is held by ONE extent or by none.
        assert!(heap.extents.holds(bases[2], LEN));
        assert!(heap.extents.holds(bases[2] + LEN - 64, 64));
        assert!(!heap.extents.holds(bases[2] + LEN - 64, 65), "past the extent's end");
        assert!(!heap.extents.holds(bases[2] + LEN, 0), "the end is not inside");
        assert!(!heap.extents.holds(1, 1));
    }

    /// A mapped extent's bitmap is its own first bytes: their bits are set from the start, so
    /// a free of an address inside the header never links a list through the bitmap.
    #[test]
    fn test_reject_freeing_an_address_in_an_extents_header() {
        let mut memory = Scratch::empty();
        let base = memory.memory(LEN);
        let table = Extents::empty();
        let header = LEN / 128;
        // SAFETY: the extent's first `LEN / 128` zero bytes are its bitmap, 16-aligned; one
        // thread; the memory outlives the table.
        unsafe { table.register(base, LEN, base as *mut AtomicU64, header) }.expect("slot");
        assert_eq!(table.claimed(), header / BLOCK_ALIGN);
        for addr in [base, base + header - BLOCK_ALIGN] {
            assert_eq!(table.claim(addr), Err(Refused::Twice), "{addr:#x}");
        }
        table.claim(base + header).expect("the first block behind the header");
        assert_eq!(table.refused(), 2);
    }

    /// The writer registers extents while readers free and take blocks of the extents they
    /// were told about — no lock anywhere: a reader that holds an address finds its bit.
    #[test]
    fn a_new_extent_is_seen_by_a_reader_without_the_lock() {
        const EXTENTS: usize = 6;
        const READERS: usize = 3;
        let mut heap = Scratch::empty();
        let bases: Vec<usize> = (0..EXTENTS).map(|_| heap.memory(LEN)).collect();
        // Addresses, so the readers' closures are `Send`; the writer turns them back.
        let bitmaps: Vec<usize> = (0..EXTENTS).map(|_| heap.bitmap(LEN) as usize).collect();
        let published: Vec<AtomicBool> = (0..EXTENTS).map(|_| AtomicBool::new(false)).collect();
        std::thread::scope(|scope| {
            let (extents, bases, published) = (&heap.extents, &bases, &published);
            for reader in 0..READERS {
                scope.spawn(move || {
                    // Each reader owns one block per extent, so no two race for a bit.
                    let mut granted = [0_usize; EXTENTS];
                    while granted.iter().any(|&n| n < 8) {
                        for (i, &base) in bases.iter().enumerate() {
                            if granted[i] == 8 {
                                continue;
                            }
                            if !published[i].load(Ordering::Acquire) {
                                assert!(!extents.holds(base, 16) || extents.count() > i);
                                continue;
                            }
                            let addr = base + reader * 64;
                            extents.claim(addr).expect("an address of a published extent");
                            assert_eq!(extents.claim(addr), Err(Refused::Twice));
                            extents.hand_out(addr);
                            granted[i] += 1;
                        }
                        std::thread::yield_now();
                    }
                });
            }
            for (i, &base) in bases.iter().enumerate() {
                let bits = bitmaps[i] as *mut AtomicU64;
                // SAFETY: this thread is the one writer; the bitmap is zero, sized for `LEN`
                // and the scratch heap's (it outlives the scope); the extents are distinct
                // allocations.
                unsafe { extents.register(base, LEN, bits, 0) }.expect("slot");
                published[i].store(true, Ordering::Release);
                std::thread::yield_now();
            }
        });
        assert_eq!(heap.extents.count(), EXTENTS);
        assert_eq!(heap.extents.claimed(), 0, "every reader handed its blocks back out");
        assert_eq!(heap.extents.refused(), READERS * EXTENTS * 8);
    }

    /// A block in no extent — past one, before one, off the 16-byte grid, in the gap between
    /// two, or freed before the heap has an extent — never gets a bit.
    #[test]
    fn test_reject_freeing_a_block_that_is_in_no_extent() {
        let (mut heap, base) = Scratch::one(LEN);
        let unregistered = heap.memory(LEN);
        for addr in [base + LEN, base - BLOCK_ALIGN, base + 8, unregistered, 0, usize::MAX - 15] {
            assert_eq!(heap.extents.claim(addr), Err(Refused::Foreign), "{addr:#x}");
            heap.extents.hand_out(addr);
        }
        let none = Extents::empty();
        assert_eq!(none.claim(base), Err(Refused::Foreign), "no extent yet");
        assert_eq!((heap.extents.refused(), heap.extents.claimed()), (6, 0));
    }

    /// Of two frees of one block exactly one is granted, in whichever extent the block lies —
    /// and the refusal in one extent says nothing about the same offset in another.
    #[test]
    fn test_reject_a_double_free_in_a_second_extent() {
        let mut heap = Scratch::empty();
        let first = heap.grow(LEN, 0).expect("slot");
        let second = heap.grow(4 * LEN, 0).expect("slot");
        let block = second + 3 * LEN + 48;
        heap.extents.claim(block).expect("the first free");
        assert_eq!(heap.extents.claim(block), Err(Refused::Twice));
        assert_eq!((heap.extents.refused(), heap.extents.claimed()), (1, 1));
        heap.extents.claim(first + 48).expect("another extent's block is its own");
        heap.extents.hand_out(block);
        heap.extents.claim(block).expect("freed again once handed out");
    }

    /// An extent is a byte array: it may start off the 16-byte grid its blocks are carved on
    /// (QEMU, 6b-3 — fourteen services refused every free). Its first and last blocks are
    /// parked, a second free is still refused, and an address off the grid is still not the
    /// heap's.
    #[test]
    fn a_heap_that_starts_off_the_grid_parks_its_blocks() {
        let mut heap = Scratch::empty();
        let base = heap.grow(LEN, 8).expect("slot") - 8;
        heap.extents.claim(base + 16).expect("the heap's first block on the grid");
        assert_eq!(heap.extents.claim(base + 16), Err(Refused::Twice));
        heap.extents.claim(base + LEN - BLOCK_ALIGN).expect("the heap's last block");
        assert_eq!(heap.extents.claim(base + 24), Err(Refused::Foreign), "off the grid");
        assert_eq!(heap.extents.claim(base + LEN), Err(Refused::Foreign), "past its end");
    }

    #[test]
    fn test_reject_registering_past_the_slots() {
        let mut heap = Scratch::empty();
        let base = heap.memory(GROWTH_SLOTS * 64 + 64);
        for i in 0..GROWTH_SLOTS {
            heap.register(base + i * 64, 64).expect("a slot is free");
        }
        let extra = base + GROWTH_SLOTS * 64;
        assert_eq!(heap.register(extra, 64), Err(Full));
        assert_eq!(heap.extents.count(), GROWTH_SLOTS);
        assert_eq!(heap.extents.claim(extra), Err(Refused::Foreign), "not registered");
        heap.extents.claim(extra - BLOCK_ALIGN).expect("the last slot's last block");
    }
}
