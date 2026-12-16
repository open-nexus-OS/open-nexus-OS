// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one descriptor ring under the block discipline (the invariants of `rings`): its
//! memory checked once, the CPU's view of a block observed before it is read, a block written
//! gate-last and published. Split out of `rings.rs` by responsibility.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/rings.rs (the ring alone, and under `Rings`)

use core::sync::atomic::{fence, Ordering};

use nexus_abi::DmaRun;
use nexus_driverkit::{CacheOps, DmaMemory, DmaShared};

use super::{RingsError, BLOCK_BYTES, REACH, RING_BYTES, RING_DESCS};
use crate::desc::{self, Words, DESC_BYTES, DESC_PER_BLOCK};

pub(super) fn reachable(run: &DmaRun) -> bool {
    run.bus.checked_add(run.len).is_some_and(|end| end <= REACH)
}

/// One descriptor ring under the block discipline.
pub struct DescRing<D: DmaMemory, C: CacheOps> {
    mem: DmaShared<D, C>,
    base: u32,
}

impl<D: DmaMemory, C: CacheOps> DescRing<D, C> {
    /// `mem` as a ring the device does not walk yet: one run, aligned to the ring's size,
    /// below 2^32. Whatever sits in the harts' caches is written back and dropped once, then
    /// every descriptor is the CPU's, the last one carrying the wrap mark.
    pub fn new(mut mem: DmaShared<D, C>) -> Result<Self, RingsError> {
        let &[run] = mem.runs() else { return Err(RingsError::RingMemory) };
        if !reachable(&run) {
            return Err(RingsError::Reach);
        }
        let size = RING_BYTES as u64;
        if mem.len() < RING_BYTES || run.len < size || !run.bus.is_multiple_of(size) {
            return Err(RingsError::RingMemory);
        }
        if mem.block().is_some_and(|b| b == 0 || !BLOCK_BYTES.is_multiple_of(b)) {
            return Err(RingsError::CacheBlock);
        }
        let base = u32::try_from(run.bus).map_err(|_| RingsError::Reach)?;
        mem.observe(0..RING_BYTES);
        let mut ring = Self { mem, base };
        for index in 0..RING_DESCS {
            let idle = desc::idle(index == RING_DESCS - 1);
            for (n, word) in idle.iter().enumerate() {
                ring.store(index * DESC_BYTES + 4 * n, *word);
            }
        }
        ring.mem.publish(0..RING_BYTES);
        Ok(ring)
    }

    /// The ring's bus address: what the ring base register is written with.
    pub fn base(&self) -> u32 {
        self.base
    }

    /// One 32-bit store into the CPU's view.
    fn store(&mut self, at: usize, value: u32) {
        if let Some(word) = self.mem.bytes_mut().get_mut(at..at + 4) {
            word.copy_from_slice(&value.to_le_bytes());
        }
    }

    /// Descriptor `index` in the CPU's view — the device's words only after [`Self::observe`].
    pub fn read(&self, index: usize) -> Words {
        let at = index % RING_DESCS * DESC_BYTES;
        let mut words = [0u32; 4];
        if let Some(raw) = self.mem.bytes().get(at..at + DESC_BYTES) {
            for (word, bytes) in words.iter_mut().zip(raw.as_chunks::<4>().0) {
                *word = u32::from_le_bytes(*bytes);
            }
        }
        words
    }

    /// Drops the CPU's line of the block holding `index`: the next read is memory's. Safe on
    /// a block in flight — its line is never dirty there (the discipline).
    pub fn observe(&mut self, index: usize) {
        let at = index % RING_DESCS / DESC_PER_BLOCK * BLOCK_BYTES;
        self.mem.observe(at..at + BLOCK_BYTES);
    }

    /// Whether the device owns no descriptor of the block holding `index`, in memory.
    pub fn block_free(&mut self, index: usize) -> bool {
        self.observe(index);
        let first = index % RING_DESCS / DESC_PER_BLOCK * DESC_PER_BLOCK;
        (first..first + DESC_PER_BLOCK).all(|i| !desc::device_owned(&self.read(i)))
    }

    /// Hands `words` to the device as descriptors `first..` of ONE block; `first` is the
    /// device's next descriptor or later. Refused (and asserted in a debug build) while the
    /// device owns a descriptor of that block: nothing is stored then. Otherwise every word
    /// but the gate's ownership word, then that word, then the block is published.
    pub fn write(&mut self, first: usize, words: &[Words]) -> Result<(), RingsError> {
        let inside = first < RING_DESCS
            && !words.is_empty()
            && first % DESC_PER_BLOCK + words.len() <= DESC_PER_BLOCK;
        let free = inside && self.block_free(first);
        debug_assert!(free, "write to a descriptor block in flight");
        if !free {
            return Err(RingsError::BlockInFlight);
        }
        for (i, w) in words.iter().enumerate().rev() {
            let at = (first + i) * DESC_BYTES;
            for (n, word) in w.iter().enumerate().skip(1) {
                self.store(at + 4 * n, *word);
            }
            if i != 0 {
                self.store(at, w[0]);
            }
        }
        // A coherent device reads the stores themselves: everything before the gate first,
        // the gate before whatever the caller tells the device next.
        fence(Ordering::SeqCst);
        self.store(first * DESC_BYTES, words[0][0]);
        fence(Ordering::SeqCst);
        let at = first / DESC_PER_BLOCK * BLOCK_BYTES;
        self.mem.publish(at..at + BLOCK_BYTES);
        Ok(())
    }
}

/// The next descriptor of a reap, if the device has returned it: `index`'s block is observed
/// once per block (`seen`), then the CPU's view is read.
pub(super) fn returned<D: DmaMemory, C: CacheOps>(
    ring: &mut DescRing<D, C>,
    index: usize,
    seen: &mut Option<usize>,
) -> Option<Words> {
    let block = index / DESC_PER_BLOCK;
    if *seen != Some(block) {
        ring.observe(index);
        *seen = Some(block);
    }
    let words = ring.read(index);
    (!desc::device_owned(&words)).then_some(words)
}
