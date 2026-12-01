// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: where the router keeps its endpoints (TASK-0330 P2, ADR-0102): a block table of
//! slots that never move, each endpoint behind its own lock (class `ipc`), so two pairs of
//! services on two harts touch no common state but two counters. The queued-byte total is an
//! atomic that a send reserves from and gives back on a refusal; an owner's total is in one
//! book its endpoints share. The registry lock is held to count an endpoint into its owner's
//! book and to name its slot, never around a slot's lock (TASK-0330 P10: it was held for a walk
//! over every endpoint at each creation and each exit); finding an endpoint by its id takes none.
//! OWNERS: @kernel-ipc-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the router's host tests (`ipc/mod.rs`: accounting against a census after
//!   2000 random operations), `tests::*` (the owner's count, its bound, a birth beside its
//!   owner's exit), `sync::block_table`, `sync::ranked`
//! INVARIANTS: a `Slot` is an endpoint under its lock; no slot's lock is held while another
//!   slot's is waited for; the counters never go below what the queues hold.
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::endpoint::Endpoint;
use super::{EndpointId, IpcError, Router, WaiterId};
use crate::cap::Held;
use crate::sync::block_table::BlockTable;
use crate::sync::lock_rank::Class;
use crate::sync::ranked::{RankedGuard, RankedLock};

/// Blocks the table may grow to: 65 536 endpoints.
const BLOCKS: usize = 1024;

/// One slot of the table: `None` until an endpoint was created in it.
pub(super) type Cell = RankedLock<Option<Endpoint>>;

/// The owners' books, by owner — the registry lock's content.
pub(super) type Owners = BTreeMap<WaiterId, Arc<OwnerBook>>;

/// What an owner's endpoints share.
pub(super) struct OwnerBook {
    /// The bytes queued in them: a send reserves from it under its endpoint's lock, with no
    /// table of owners on its way (ADR-0102).
    pub(super) bytes: AtomicUsize,
    /// How many live ones there are, and on their way into a slot.
    live: AtomicUsize,
    /// The owner is gone: an endpoint that meets this in its slot's hold is not born. Set before
    /// the walk that closes the owner's endpoints, so the walk or the birth sees the other.
    gone: AtomicBool,
}

impl OwnerBook {
    const fn new() -> Self {
        Self { bytes: AtomicUsize::new(0), live: AtomicUsize::new(0), gone: AtomicBool::new(false) }
    }

    /// Counts one endpoint in; `None` at `bound`. Called under the registry lock.
    fn count(self: &Arc<Self>, bound: usize) -> Option<Counted> {
        (self.live.load(Ordering::Acquire) < bound).then(|| {
            self.live.fetch_add(1, Ordering::AcqRel);
            Counted(self.clone())
        })
    }

    /// The owner is gone; whether an endpoint of it is left to close.
    pub(super) fn leave(&self) -> bool {
        self.gone.store(true, Ordering::Release);
        self.live.load(Ordering::Acquire) != 0
    }

    pub(super) fn gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }
}

/// One live endpoint in its owner's count; dropped as it dies.
pub(super) struct Counted(Arc<OwnerBook>);

impl Counted {
    pub(super) fn book(&self) -> &Arc<OwnerBook> {
        &self.0
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::AcqRel);
    }
}

/// An endpoint under its lock.
pub(super) struct Slot<'a>(RankedGuard<'a, Option<Endpoint>>);

impl Deref for Slot<'_> {
    type Target = Endpoint;
    fn deref(&self) -> &Endpoint {
        match self.0.as_ref() {
            Some(endpoint) => endpoint,
            // `Router::ep` hands out a slot only where an endpoint is.
            None => unreachable!("an empty slot was handed out"),
        }
    }
}

impl DerefMut for Slot<'_> {
    fn deref_mut(&mut self) -> &mut Endpoint {
        match self.0.as_mut() {
            Some(endpoint) => endpoint,
            None => unreachable!("an empty slot was handed out"),
        }
    }
}

/// An empty table.
pub(super) fn new_slots() -> BlockTable<Cell> {
    BlockTable::with_blocks(BLOCKS)
}

impl Router {
    /// Endpoint `id` under its lock; `None` where none was ever created.
    pub(super) fn ep(&self, id: EndpointId) -> Option<Slot<'_>> {
        let guard = self.slots.get(id as usize)?.lock();
        guard.is_some().then_some(Slot(guard))
    }

    /// The ids ever created (dead ones included).
    pub(super) fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Runs `f` on every endpoint ever created, one at a time under its lock.
    pub(super) fn each(&self, mut f: impl FnMut(EndpointId, &mut Endpoint)) {
        for id in 0..self.slots.len() as EndpointId {
            if let Some(mut ep) = self.ep(id) {
                f(id, &mut ep);
            }
        }
    }

    /// Puts `endpoint` into slot `id` — a new slot, or one `free` says may be reused, asked in
    /// the same hold. An endpoint whose owner left meanwhile goes in dead: its slot is reused.
    pub(super) fn install(
        &self,
        id: EndpointId,
        mut endpoint: Endpoint,
        free: impl FnOnce(&Option<Endpoint>) -> bool,
    ) -> Result<(), IpcError> {
        let mut cell = self.slots.get(id as usize).ok_or(IpcError::NoSuchEndpoint)?.lock();
        if !free(&cell) {
            return Err(IpcError::NoSuchEndpoint);
        }
        let born = !endpoint.book.as_ref().is_some_and(|book| book.gone());
        if !born {
            endpoint.die();
        }
        *cell = Some(endpoint);
        if born {
            Ok(())
        } else {
            Err(IpcError::NoSuchEndpoint)
        }
    }

    /// Adds an empty slot. The caller holds the registry lock.
    pub(super) fn grow(&self) -> Option<EndpointId> {
        self.slots
            .grow(crate::kheap::admits, || RankedLock::new(Class::Ipc, None))
            .ok()
            .map(|index| index as EndpointId)
    }

    /// One endpoint counted into `owner`'s book, which is made at its first. `Err`: the owner is
    /// at its bound, or the heap refuses a book.
    pub(super) fn count_in(
        owners: &mut Owners,
        owner: Option<WaiterId>,
        bound: usize,
    ) -> Result<Option<Counted>, IpcError> {
        let Some(owner) = owner else { return Ok(None) };
        let book = match owners.get(&owner) {
            Some(book) => book.clone(),
            // ADR-0091: above the heap's reserve, or the endpoint is not made.
            None if crate::kheap::admits(8 * core::mem::size_of::<usize>()) => {
                let book = Arc::new(OwnerBook::new());
                owners.insert(owner, book.clone());
                book
            }
            None => return Err(IpcError::NoSpace),
        };
        book.count(bound).map(Some).ok_or(IpcError::NoSpace)
    }

    /// Reserves `len` queued bytes for a message into `ep` from the global and the owner's
    /// budget; false (and nothing taken) where either is spent. The caller holds `ep`'s lock.
    pub(super) fn reserve(&self, ep: &Endpoint, len: usize) -> bool {
        let total = self.queued_bytes_total.fetch_add(len, Ordering::AcqRel);
        if total.saturating_add(len) > self.max_queued_bytes_total {
            self.queued_bytes_total.fetch_sub(len, Ordering::AcqRel);
            return false;
        }
        if let Some(book) = &ep.book {
            let owned = book.bytes.fetch_add(len, Ordering::AcqRel);
            if owned.saturating_add(len) > self.max_queued_bytes_per_owner {
                book.bytes.fetch_sub(len, Ordering::AcqRel);
                self.queued_bytes_total.fetch_sub(len, Ordering::AcqRel);
                return false;
            }
        }
        true
    }

    /// Gives `len` queued bytes of `ep` back to both budgets. The caller holds `ep`'s lock.
    pub(super) fn release(&self, ep: &Endpoint, len: usize) {
        self.queued_bytes_total.fetch_sub(len, Ordering::AcqRel);
        if let Some(book) = &ep.book {
            book.bytes.fetch_sub(len, Ordering::AcqRel);
        }
    }

    /// Capabilities a close took out of dead queues: kept for the caller's release loop
    /// (`take_in_flight_dropped`). Called with no endpoint held.
    pub(super) fn retire(&self, mut dropped: Vec<Held>) {
        if !dropped.is_empty() {
            self.in_flight_dropped.lock().append(&mut dropped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: WaiterId = 7;

    fn live(router: &Router) -> usize {
        router.owners.lock().get(&OWNER).map_or(0, |book| book.live.load(Ordering::Relaxed))
    }

    #[test]
    fn an_owners_live_count_follows_births_deaths_and_reuse() {
        let router = Router::new(0);
        let a = router.create_endpoint(4, Some(OWNER)).unwrap();
        let b = router.create_endpoint(4, Some(OWNER)).unwrap();
        let _ = router.create_endpoint(4, None).unwrap();
        assert_eq!(live(&router), 2);
        let _ = router.close_endpoint(a).unwrap();
        assert_eq!(live(&router), 1);
        assert_eq!(router.revive_endpoint(a, 4, Some(OWNER)), Ok(a));
        assert_eq!(live(&router), 2);
        // A slot in use is not reused, and the refused birth leaves the count as it was.
        assert_eq!(router.revive_endpoint(b, 4, Some(OWNER)), Err(IpcError::NoSuchEndpoint));
        assert_eq!(live(&router), 2);
        let _ = router.close_endpoints_for_owner(OWNER);
        assert_eq!((live(&router), router.live_endpoint_count()), (0, 1));
    }

    #[test]
    fn test_reject_an_endpoint_above_its_owners_bound() {
        let router = Router::new(0);
        let mut owners = router.owners.lock();
        let held: Vec<_> =
            (0..2).map(|_| Router::count_in(&mut owners, Some(OWNER), 2).ok().unwrap()).collect();
        assert!(matches!(Router::count_in(&mut owners, Some(OWNER), 2), Err(IpcError::NoSpace)));
        drop(held);
        assert!(Router::count_in(&mut owners, Some(OWNER), 2).is_ok(), "a death makes room");
    }

    /// A birth counted in before its owner left, placed after the exit's walk: not born, and its
    /// slot is there for the next.
    #[test]
    fn test_reject_an_endpoint_born_after_its_owner_left() {
        let router = Router::new(0);
        let (id, endpoint) = {
            let mut owners = router.owners.lock();
            let counted = Router::count_in(&mut owners, Some(OWNER), 8).ok().unwrap();
            let id = router.grow().unwrap();
            let counts = crate::cap::HeldCounts::endpoint(id, Some(OWNER)).unwrap();
            (id, Endpoint::with_depth(4, Some(OWNER), counts, counted))
        };
        let _ = router.close_endpoints_for_owner(OWNER);
        assert_eq!(router.install(id, endpoint, Option::is_none), Err(IpcError::NoSuchEndpoint));
        assert_eq!(router.live_endpoint_count(), 0);
        assert_eq!(router.reusable_dead_endpoint(), Some(id));
    }
}
