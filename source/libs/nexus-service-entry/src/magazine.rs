// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a thread's own stock of freed class blocks (TASK-0366 P2, RFC-0124) — what lets
//! the service heap scale with the harts. Per size class a small fixed magazine in the thread's
//! control block: an allocation pops, a free pushes, and neither takes the heap's lock nor
//! writes a word another thread reads — except the block's bit in its extent's bitmap
//! (`crate::extents::Extents`), which is what still refuses a double free whichever threads
//! are involved. An empty magazine refills a batch from the central lists under the heap's
//! lock; a full one spills half; a thread's end spills everything.
//!
//! WHY MAGAZINES AND NOT A HEAP PER THREAD: a block freed by another thread than the one that
//! allocated it (a job's result, a reply buffer) must come back into circulation without a
//! remote-free protocol. A magazine just holds addresses; whoever frees a block parks it, and
//! the central lists are the exchange.
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `magazine_tests.rs` (host threads, miri): a block is in exactly one place;
//!   `test_reject_double_free_across_threads`
//! INVARIANTS:
//!   - A block is in exactly one of: handed out, one thread's magazine, a central list.
//!   - Its bit is set exactly while it is not handed out: a free sets it first (and is refused
//!     if it was set), an allocation clears it last.
//!   - A magazine is never full between two operations: the free that fills it reports so, and
//!     its caller spills before the next one.
//!   - All-zero bytes are the empty magazines — a thread's control block starts zeroed.
//!
//! ADR: docs/adr/0065-app-host-frame-phase-allocates-from-a-generation-arena.md

use crate::extents::Extents;
use crate::freelist::{Central, Refused, CLASS_SIZES};

const CLASSES: usize = CLASS_SIZES.len();

/// Blocks a thread parks per class before it spills half to the central lists.
pub(crate) const DEPTH: usize = 15;

/// Blocks a refill brings from the central lists, and a spill leaves in the magazine.
const BATCH: usize = DEPTH / 2;

/// `usize` words a thread's magazines occupy in its control block.
pub(crate) const WORDS: usize = 2 + CLASSES * DEPTH;

/// One thread's parked blocks, per class.
#[repr(C)]
pub(crate) struct Magazines {
    held: [u8; CLASSES],
    slots: [[usize; DEPTH]; CLASSES],
    /// The extent this thread's last block was found in (TASK-0111 P0): the first one asked
    /// for the next block's bit, so a free or an allocation does not scan the extent table.
    /// A memory, never a truth — any value is safe (`Extents::claim_near`), `0` included.
    near: usize,
}

const _: () = {
    assert!(DEPTH <= u8::MAX as usize && BATCH >= 1 && BATCH < DEPTH);
    assert!(CLASSES == core::mem::size_of::<usize>(), "the counts fill one word");
    assert!(core::mem::size_of::<Magazines>() == WORDS * core::mem::size_of::<usize>());
    assert!(core::mem::align_of::<Magazines>() == core::mem::align_of::<usize>());
};

impl Magazines {
    #[cfg(test)]
    pub(crate) const fn empty() -> Self {
        Self { held: [0; CLASSES], slots: [[0; DEPTH]; CLASSES], near: 0 }
    }

    /// Blocks parked here, over every class.
    pub(crate) fn held(&self) -> usize {
        self.held.iter().map(|&n| usize::from(n)).sum()
    }

    fn pop(&mut self, class: usize) -> Option<usize> {
        let held = usize::from(self.held[class]).checked_sub(1)?;
        self.held[class] = held as u8;
        self.slots[class].get(held).copied()
    }

    /// Parks `addr`; `false` (nothing changed) when the class's magazine is full.
    fn park(&mut self, class: usize, addr: usize) -> bool {
        let held = usize::from(self.held[class]);
        let Some(slot) = self.slots[class].get_mut(held) else {
            return false;
        };
        *slot = addr;
        self.held[class] = (held + 1) as u8;
        true
    }

    /// A block of `class` parked by this thread, handed out — no lock, no shared write but the
    /// block's bit.
    pub(crate) fn take(&mut self, bits: &Extents, class: usize) -> Option<usize> {
        let addr = self.pop(class)?;
        bits.hand_out_near(addr, &mut self.near);
        Some(addr)
    }

    /// The empty magazine's way, UNDER THE HEAP'S LOCK: brings up to [`BATCH`] blocks of
    /// `class` from the central list and hands one more out. `None`: the central list is empty
    /// too — the caller carves.
    ///
    /// # Safety
    /// [`Central::pop`]'s.
    pub(crate) unsafe fn refill(
        &mut self,
        bits: &Extents,
        class: usize,
        central: &mut Central,
    ) -> Option<usize> {
        // SAFETY: the caller's contract.
        let first = unsafe { central.pop(class) }?;
        while usize::from(self.held[class]) < BATCH {
            // SAFETY: the caller's contract.
            match unsafe { central.pop(class) } {
                Some(addr) if self.park(class, addr) => {}
                _ => break,
            }
        }
        bits.hand_out_near(first, &mut self.near);
        Some(first)
    }

    /// A free: claims the block's bit — refused, with nothing written, if the block is not
    /// handed out (a double free, whoever freed it first) or in no extent — then parks it
    /// here. With `poison` the bytes after the first word are filled with `0xDE`, so a
    /// use-after-free fails as loudly as a use-after-reset in the arena.
    ///
    /// `Ok(true)`: this free filled the class's magazine — the caller [`Magazines::spill`]s it
    /// under the heap's lock before this thread's next free.
    ///
    /// # Safety
    /// `addr` is a block this allocator carved for `class` and nothing references it any more
    /// — or one that is not handed out, which is refused without a byte written.
    pub(crate) unsafe fn give(
        &mut self,
        bits: &Extents,
        class: usize,
        addr: usize,
        poison: bool,
    ) -> Result<bool, Refused> {
        bits.claim_near(addr, &mut self.near)?;
        if poison {
            let word = core::mem::size_of::<usize>();
            // SAFETY: the claim made the block this call's alone; it spans the class's size.
            unsafe {
                core::ptr::write_bytes((addr + word) as *mut u8, 0xDE, CLASS_SIZES[class] - word);
            }
        }
        // Never full here (the spill contract); were it, the block stays claimed and out of
        // circulation — lost, never handed to two owners.
        let _parked = self.park(class, addr);
        Ok(usize::from(self.held[class]) == DEPTH)
    }

    /// UNDER THE HEAP'S LOCK: returns blocks of `class` to the central list until `keep` are
    /// left here.
    ///
    /// # Safety
    /// As [`Magazines::spill_all`].
    unsafe fn spill_to(&mut self, class: usize, central: &mut Central, keep: usize) {
        while usize::from(self.held[class]) > keep {
            let Some(addr) = self.pop(class) else {
                break;
            };
            // SAFETY: the caller's contract — the block is claimed and on no list.
            unsafe { central.push(class, addr) };
        }
    }

    /// UNDER THE HEAP'S LOCK: a full magazine gives half back.
    ///
    /// # Safety
    /// As [`Magazines::spill_all`].
    pub(crate) unsafe fn spill(&mut self, class: usize, central: &mut Central) {
        // SAFETY: the caller's contract.
        unsafe { self.spill_to(class, central, BATCH) };
    }

    /// UNDER THE HEAP'S LOCK: a thread's end gives everything back.
    ///
    /// # Safety
    /// The magazines are this allocator's: every block in them was claimed by
    /// [`Magazines::give`] or brought by [`Magazines::refill`], so [`Central::push`]'s contract
    /// holds for each.
    pub(crate) unsafe fn spill_all(&mut self, central: &mut Central) {
        for class in 0..CLASSES {
            // SAFETY: the caller's contract.
            unsafe { self.spill_to(class, central, 0) };
        }
    }
}

#[cfg(test)]
#[path = "magazine_tests.rs"]
mod tests;
