// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what `AddressSpaceManager` names a new space with — its ASID and its slot — split
//! out of `address_space.rs` (module-size ratchet, TASK-0333 6c-1a). The pool and the rule of
//! its recycle are `crate::asid_pool` (pure, host-proven); here is the registry's content and
//! [`name`], which recycles an exhausted pool behind a flush of every hart with the registry
//! free.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `crate::asid_pool`'s tests (host); every QEMU lane's exit storm recycles
//!   (200 processes) and ends `spaces_left=0`
//! ADR: docs/adr/0001-runtime-roles-and-boundaries.md

use crate::asid_pool::{AsidPool, Parked, BITMAP_WORDS, WORD_BITS};
use crate::types::Asid;

pub(super) use crate::asid_pool::MAX_ASIDS;

/// What a new space is named with: its ASID and its slot. The registry's content — a slot's own
/// lock is never asked whether it is free (TASK-0330 P10).
pub(super) struct SpaceNames {
    pub(super) asids: AsidAllocator,
    /// A bit per slot that holds a space or is about to.
    taken: [u64; BITMAP_WORDS],
}

impl SpaceNames {
    pub(super) const fn new() -> Self {
        Self { asids: AsidAllocator(AsidPool::new()), taken: [0; BITMAP_WORDS] }
    }

    /// Claims the first free slot of `len`.
    pub(super) fn claim(&mut self, len: usize) -> Option<usize> {
        let at = self.taken.iter().enumerate().find_map(|(word, &bits)| {
            (bits != u64::MAX).then(|| word * WORD_BITS + bits.trailing_ones() as usize)
        })?;
        (at < len).then(|| self.set(at))
    }

    /// Claims slot `at`, just added, and answers it.
    pub(super) fn set(&mut self, at: usize) -> usize {
        if let Some(word) = self.taken.get_mut(at / WORD_BITS) {
            *word |= 1 << (at % WORD_BITS);
        }
        at
    }

    /// Slot `at` is empty again.
    pub(super) fn release(&mut self, at: usize) {
        if let Some(word) = self.taken.get_mut(at / WORD_BITS) {
            *word &= !(1 << (at % WORD_BITS));
        }
    }
}

/// The pool, speaking `Asid`.
pub(super) struct AsidAllocator(AsidPool);

impl AsidAllocator {
    /// Parks `asid`: named again only after a flush of every hart ([`name`]).
    pub(super) fn free(&mut self, asid: Asid) {
        self.0.free(asid.as_raw());
    }
}

/// Recycles a caller tries before the pool counts as exhausted: another creator may take the
/// names a flush released.
const RECYCLES: usize = 4;

/// An ASID for a new space. An exhausted pool is recycled behind a flush of every hart — with
/// the registry free (RFC-0102: no lock across a wait for another hart): the parked names are
/// read under the lock, every hart flushes and acks with nothing held, and exactly those names
/// are released under the lock again, if no other recycle came between (`AsidPool::release`).
pub(super) fn name(names: &crate::sync::ranked::RankedLock<SpaceNames>) -> Option<Asid> {
    for _ in 0..RECYCLES {
        let parked: Parked = match names.lock().asids.0.allocate() {
            Ok(asid) => return Some(Asid::from_raw(asid)),
            Err(parked) => parked?,
        };
        crate::smp::tlb::shootdown_all();
        names.lock().asids.0.release(&parked);
    }
    None
}
