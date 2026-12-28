// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: size-class free lists over blocks the bump handed out — the half
//! of ADR-0065 that makes DURABLE state reclaimable (TASK-0077C P3).
//!
//! The frame arena made the frame flat. What still advanced the base heap —
//! measured at 432 B per layout on a real boot, 200–256 B per structural
//! dispatch on the host — is the reduce path: a dispatch queue and a
//! changed-field list built fresh per dispatch, and above all a store field
//! overwritten with a new `Value::Str` whose predecessor's bytes stay on a
//! heap that never frees. None of that belongs in a frame arena; durable state
//! must not. So the base heap has to free.
//!
//! WHY SEGREGATED FITS AND NOT A GENERAL ALLOCATOR: fixed classes, LIFO reuse,
//! no splitting, no coalescing, no search. Every operation is O(1) and every
//! outcome is a function of the request sequence alone — the property every OS
//! service relies on, and the reason ADR-0065 rejected a general free-list on
//! every service's floor. Internal waste is bounded by class rounding (< 2×),
//! and a class's memory is reused by that class for the life of the process,
//! so a session's working set is bounded by its peak per class. This is what
//! real small-object allocators do; it is not novel, which is the point.
//!
//! The rule is intrusive — a freed block's first word links to the next — and
//! is proven on the host over a plain byte buffer. The OS glue in `lib.rs`
//! consults it before the bump and after the arena check, in every service
//! (TASK-0333 6b-3: no service's heap is a bump that never frees).
//!
//! TWO PARTS since the heap scales with the harts (TASK-0366 P2): [`Central`], the lists
//! themselves, lives under the heap's lock and is where threads exchange blocks; the bitmaps
//! of the heap's extents (`crate::extents::Extents`, one ATOMIC bit per block slot) are shared
//! without a lock. A block's bit is set exactly while the block is not handed out — parked in
//! a thread's magazine (`crate::magazine`) or on a central list. A free claims the bit first,
//! so a second free of the block is refused whichever thread comes second — its link would
//! close a list on itself and hand the block to two owners — and counted.
//!
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the unit tests below (host); the bitmaps in `crate::extents`, the magazines
//!   in `crate::magazine`
//! ADR: docs/adr/0065-app-host-frame-phase-allocates-from-a-generation-arena.md

/// Block sizes, ascending. Multiples of [`BLOCK_ALIGN`], so every block is
/// [`BLOCK_ALIGN`]-aligned and any request with a smaller alignment can reuse
/// any block of its class.
pub(crate) const CLASS_SIZES: [usize; 8] = [16, 32, 64, 128, 256, 512, 1024, 2048];

/// Alignment every class block has. Requests needing more go to the bump and
/// never enter a list — both on allocation AND on free, by the same rule.
pub(crate) const BLOCK_ALIGN: usize = 16;

/// The class a request belongs to, or `None` for one the lists never serve:
/// larger than the biggest class, or aligned beyond [`BLOCK_ALIGN`].
///
/// ONE function for both paths. `alloc` rounds a request UP to its class and
/// `dealloc` finds the class from the same size, so a block always returns to
/// the class it was carved for — the invariant the intrusive links rest on.
pub(crate) fn class_for(size: usize, align: usize) -> Option<usize> {
    if align > BLOCK_ALIGN {
        return None;
    }
    CLASS_SIZES.iter().position(|&c| size <= c)
}

/// Why a free was not parked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The block is not handed out: a double free.
    Twice,
    /// The block is in none of the heap's extents (outside them, or off their grid).
    Foreign,
    /// A block with a mapping of its own (`crate::grow::direct_len`) that the kernel does not
    /// know: freed before, or never mapped.
    Unmapped,
}

/// Per-class LIFO stacks of freed blocks, linked through the blocks themselves (`0` is the
/// empty list; no block ever sits at address 0). Under the heap's lock: where a thread's
/// magazine refills from and spills to.
pub(crate) struct Central {
    heads: [usize; CLASS_SIZES.len()],
    /// Blocks currently on a list — what the probe reports as reclaimable.
    free_blocks: usize,
}

impl Central {
    pub(crate) const fn empty() -> Self {
        Self { heads: [0; CLASS_SIZES.len()], free_blocks: 0 }
    }

    /// Takes a block of `class`, if one was freed earlier. Its bit stays set: the caller parks
    /// it in a magazine or hands it out (`Extents::hand_out`).
    ///
    /// # Safety
    /// Every address on the list was handed to [`Central::push`] by this allocator and is
    /// readable for `CLASS_SIZES[class]` bytes.
    pub(crate) unsafe fn pop(&mut self, class: usize) -> Option<usize> {
        let head = self.heads[class];
        if head == 0 {
            return None;
        }
        // SAFETY: `head` is a block this allocator owns; its first word is the link `push`
        // wrote.
        self.heads[class] = unsafe { core::ptr::read(head as *const usize) };
        self.free_blocks -= 1;
        Some(head)
    }

    /// Puts a block on `class`'s list.
    ///
    /// # Safety
    /// `addr` is a block this allocator carved for `class`, CLAIMED (`Extents::claim`) and on
    /// no list: nothing references it, and its first word is this list's to write.
    pub(crate) unsafe fn push(&mut self, class: usize, addr: usize) {
        // SAFETY: the caller guarantees exclusive ownership of the block.
        unsafe { core::ptr::write(addr as *mut usize, self.heads[class]) };
        self.heads[class] = addr;
        self.free_blocks += 1;
    }

    /// Blocks currently parked on the lists.
    pub(crate) fn free_blocks(&self) -> usize {
        self.free_blocks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extents::scratch::Scratch;
    use crate::extents::Extents;

    /// An 8 KiB scratch heap standing in for the heap's memory, with its bitmap, and its base.
    fn region() -> (Scratch, usize) {
        Scratch::one(8192)
    }

    /// The bitmap over the scratch heap.
    fn bits(scratch: &Scratch) -> &Extents {
        &scratch.extents
    }

    /// A free as the allocator makes it: claim, then onto the list.
    unsafe fn free(
        bits: &Extents,
        lists: &mut Central,
        class: usize,
        addr: usize,
    ) -> Result<(), Refused> {
        bits.claim(addr)?;
        unsafe { lists.push(class, addr) };
        Ok(())
    }

    /// An allocation as the allocator makes it: off the list, then handed out.
    unsafe fn take(bits: &Extents, lists: &mut Central, class: usize) -> Option<usize> {
        let addr = unsafe { lists.pop(class) }?;
        bits.hand_out(addr);
        Some(addr)
    }

    /// TASK-0333 6b-3: a block already on a list is refused a second time — its link would close
    /// the list on itself and two later requests would get the same bytes. The refusal writes
    /// nothing, counts, and the block is taken once; freed again after that, it is parked.
    #[test]
    fn test_reject_a_double_free_of_a_class_block() {
        let (buf, base) = region();
        let (bits, mut lists) = (bits(&buf), Central::empty());
        unsafe {
            free(bits, &mut lists, 1, base + 32).expect("the first free");
            assert_eq!(free(bits, &mut lists, 1, base + 32), Err(Refused::Twice));
            assert_eq!((lists.free_blocks(), bits.refused(), bits.claimed()), (1, 1, 1));
            assert_eq!(take(bits, &mut lists, 1), Some(base + 32));
            assert_eq!(take(bits, &mut lists, 1), None, "the list did not close on itself");
            assert_eq!(bits.claimed(), 0);
            free(bits, &mut lists, 1, base + 32).expect("freed again once taken");
        }
    }

    /// A block that is in no extent never enters a list (the bitmap's own refusals:
    /// `crate::extents`, `test_reject_freeing_a_block_that_is_in_no_extent`).
    #[test]
    fn test_reject_freeing_a_block_that_is_not_the_heaps() {
        let (buf, base) = region();
        let (bits, mut lists) = (bits(&buf), Central::empty());
        unsafe {
            for addr in [base + 8192, base - BLOCK_ALIGN, base + 8] {
                assert_eq!(free(bits, &mut lists, 0, addr), Err(Refused::Foreign), "{addr:#x}");
            }
        }
        assert_eq!((lists.free_blocks(), bits.refused(), bits.claimed()), (0, 3, 0));
    }

    #[test]
    fn requests_round_up_to_their_class_and_large_or_overaligned_ones_have_none() {
        assert_eq!(class_for(1, 1), Some(0));
        assert_eq!(class_for(16, 8), Some(0));
        assert_eq!(class_for(17, 8), Some(1));
        assert_eq!(class_for(2048, 16), Some(7));
        assert_eq!(class_for(2049, 8), None, "beyond the largest class is the bump's");
        assert_eq!(class_for(64, 32), None, "over-aligned requests never enter a list");
    }

    /// THE property: a freed block comes back for the next request of its
    /// class, at the SAME address. That is what turns "durable state churns"
    /// into "durable state has a bounded working set".
    #[test]
    fn a_freed_block_is_reused_by_its_class_at_the_same_address() {
        let (buf, base) = region();
        let (bits, mut lists) = (bits(&buf), Central::empty());
        let class = class_for(40, 8).expect("class");
        unsafe {
            assert_eq!(take(bits, &mut lists, class), None, "nothing freed yet");
            free(bits, &mut lists, class, base).expect("parked");
            assert_eq!(lists.free_blocks(), 1);
            assert_eq!(take(bits, &mut lists, class), Some(base), "the same bytes come back");
            assert_eq!(take(bits, &mut lists, class), None, "and only once");
        }
    }

    #[test]
    fn classes_never_share_blocks() {
        let (buf, base) = region();
        let (bits, mut lists) = (bits(&buf), Central::empty());
        unsafe {
            free(bits, &mut lists, 2, base).expect("parked");
            assert_eq!(take(bits, &mut lists, 3), None, "a bigger class stole a smaller block");
            assert_eq!(take(bits, &mut lists, 1), None, "a smaller class stole a bigger one");
            assert_eq!(take(bits, &mut lists, 2), Some(base));
        }
    }

    #[test]
    fn reuse_is_lifo() {
        let (buf, base) = region();
        let (bits, mut lists) = (bits(&buf), Central::empty());
        let (a, b, c) = (base, base + 64, base + 128);
        unsafe {
            for addr in [a, b, c] {
                free(bits, &mut lists, 2, addr).expect("parked");
            }
            assert_eq!(lists.free_blocks(), 3);
            for addr in [c, b, a] {
                assert_eq!(take(bits, &mut lists, 2), Some(addr));
            }
            assert_eq!(take(bits, &mut lists, 2), None);
        }
    }
}
