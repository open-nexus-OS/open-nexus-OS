// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the pool of ASIDs and the rule of its recycle (TASK-0330 P10, RFC-0102) — pure, so
//! the host proves it. A bitmap over [`MAX_ASIDS`], ASID 0 the kernel's; a freed ASID is parked
//! until every hart flushed after its parking. The flush waits for other harts, so the pool's
//! lock is not held across it: an exhausted pool hands out what is parked now ([`Parked`]), the
//! caller flushes with nothing held (`mm::asid::name`), and [`AsidPool::release`] frees exactly
//! those names — unless another recycle came between, whose release already did.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `tests` here (host); every QEMU lane's exit storm recycles (200 processes)
//! ADR: docs/adr/0104-a-task-is-its-record-the-process-lock-is-the-lifecycle-s-gate-one-syscall-entry-and-no-kernel-lock.md

/// Maximum ASIDs made available by the allocator.
pub const MAX_ASIDS: usize = 256;
pub(crate) const WORD_BITS: usize = core::mem::size_of::<u64>() * 8;
pub(crate) const BITMAP_WORDS: usize = MAX_ASIDS.div_ceil(WORD_BITS);

pub struct AsidPool {
    bitmap: [u64; BITMAP_WORDS],
    next: usize,
    /// The quarantine: a freed ASID stays parked (its allocation bit kept set) until every hart
    /// flushed after it was parked — a hart may still hold translations tagged with it.
    quarantined: [u64; BITMAP_WORDS],
    /// Recycles so far: a release names the round it read the parked names in.
    round: u64,
}

/// The names parked when the pool was found exhausted, and the recycle round that saw them.
pub struct Parked {
    round: u64,
    names: [u64; BITMAP_WORDS],
}

impl Default for AsidPool {
    fn default() -> Self {
        Self::new()
    }
}

impl AsidPool {
    pub const fn new() -> Self {
        let mut bitmap = [0u64; BITMAP_WORDS];
        // Reserve ASID 0 for the kernel/global mappings.
        bitmap[0] |= 1;
        Self { bitmap, next: 1, quarantined: [0u64; BITMAP_WORDS], round: 0 }
    }

    /// A free ASID, or — the pool is exhausted — the names parked now, for the caller to
    /// release after a flush of every hart (`Err(None)`: nothing is parked, every ASID names
    /// a live space).
    pub fn allocate(&mut self) -> Result<u16, Option<Parked>> {
        if let Some(asid) = self.try_allocate() {
            return Ok(asid);
        }
        let parked = Parked { round: self.round, names: self.quarantined };
        Err(parked.names.iter().any(|&word| word != 0).then_some(parked))
    }

    /// Releases the names `parked` saw, after every hart flushed: they were parked before the
    /// flush began, so no hart holds a translation tagged with one. A release that another
    /// came before changes nothing — what it saw may be in use, or parked again since a flush.
    pub fn release(&mut self, parked: &Parked) {
        if parked.round != self.round {
            return;
        }
        self.round += 1;
        for word in 0..BITMAP_WORDS {
            self.bitmap[word] &= !parked.names[word];
            self.quarantined[word] &= !parked.names[word];
        }
        // Keep ASID 0 permanently reserved for the kernel.
        self.bitmap[0] |= 1;
    }

    fn try_allocate(&mut self) -> Option<u16> {
        for _ in 0..MAX_ASIDS {
            let index = self.next % MAX_ASIDS;
            let word = index / WORD_BITS;
            let bit = index % WORD_BITS;
            self.next = (index + 1) % MAX_ASIDS;
            if self.bitmap[word] & (1 << bit) == 0 {
                self.bitmap[word] |= 1 << bit;
                return Some(index as u16);
            }
        }
        None
    }

    /// Parks `asid` instead of clearing it: named again only after a flush of every hart that
    /// may hold translations tagged with it ([`AsidPool::release`]).
    pub fn free(&mut self, asid: u16) {
        let index = asid as usize;
        if index < MAX_ASIDS {
            self.quarantined[index / WORD_BITS] |= 1 << (index % WORD_BITS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Every ASID taken, the first `freed` of them freed again: what a recycle starts from.
    fn exhausted(freed: usize) -> (AsidPool, Vec<u16>) {
        let mut pool = AsidPool::new();
        let all: Vec<u16> = core::iter::from_fn(|| pool.allocate().ok()).collect();
        assert_eq!(all.len(), MAX_ASIDS - 1, "every ASID but the kernel's");
        assert!(!all.contains(&0), "ASID 0 is the kernel's");
        for &asid in &all[..freed] {
            pool.free(asid);
        }
        (pool, all)
    }

    #[test]
    fn a_freed_asid_is_named_again_only_after_the_flush_that_follows_its_parking() {
        let (mut pool, all) = exhausted(2);
        let Err(Some(parked)) = pool.allocate() else { panic!("parked names") };
        // Freed after the names were read: no flush that began before covers it.
        pool.free(all[2]);
        pool.release(&parked);
        let again = [pool.allocate().ok(), pool.allocate().ok()];
        assert!(again.contains(&Some(all[0])) && again.contains(&Some(all[1])));
        let Err(Some(late)) = pool.allocate() else { panic!("the late one stays parked") };
        pool.release(&late);
        assert_eq!(pool.allocate().ok(), Some(all[2]));
    }

    /// Two creators read the same parked names; the second release must not free a name the
    /// first one's creator already lives under.
    #[test]
    fn test_reject_a_release_another_recycle_came_before() {
        let (mut pool, all) = exhausted(1);
        let Err(Some(first)) = pool.allocate() else { panic!("parked names") };
        let Err(Some(second)) = pool.allocate() else { panic!("parked names") };
        pool.release(&first);
        assert_eq!(pool.allocate().ok(), Some(all[0]), "the first creator's space");
        pool.release(&second);
        assert!(matches!(pool.allocate(), Err(None)), "a live name is nobody's to take");
    }

    #[test]
    fn test_reject_a_recycle_with_nothing_parked() {
        let (mut pool, _) = exhausted(0);
        assert!(matches!(pool.allocate(), Err(None)));
    }
}
