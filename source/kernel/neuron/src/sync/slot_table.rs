// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a table of kernel objects named by an id (TASK-0330 P2, ADR-0102) — the waitsets
//! and the fences. Each object sits behind its own lock, at a slot that never moves, so two
//! harts working on two objects share nothing but the count; finding an object by its id takes
//! no table lock. An id is its slot's index and the number of the slot's tenant: a slot knows
//! which tenant it holds, so an id whose object was freed names nothing, also once the slot has
//! a new tenant. An insert counts itself in, then looks for the free slot that count keeps for
//! it (TASK-0330 P10: no registry is held around a slot's lock). The table grows by a block of
//! slots when the count finds none to spare (ADR-0093: the heap bounds it; a constant of 64
//! refused the desktop's 33rd app a waitset, board 2026-12-28).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests::*`: ids differ, a stale id is refused after its slot is reused,
//!   growth, a heap that refuses, a slot is retired after its last tenant, inserts and removals
//!   of many threads while the table grows, removal by a predicate); on the kernel's own heap
//!   `KSELFTEST: tables grow ok (`
//! INVARIANTS: an id is given once and never again — a slot that had all its tenants is retired;
//!   id 0 is never issued; a caller's closure runs under the object's lock and takes no lock of
//!   a lower class; growth is serialized by the table's registry lock, under which no slot's
//!   lock is taken.
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use core::sync::atomic::{AtomicUsize, Ordering};

use super::block_table::{BlockTable, BLOCK};
use super::lock_rank::Class;
use super::ranked::RankedLock;

/// The bits of an id that are its slot's index: 16384 objects, far more than the heap of a
/// machine holds processes for. The other 18 number the slot's tenants.
const INDEX_BITS: u32 = 14;
const SLOTS: usize = 1 << INDEX_BITS;
/// The tenants one slot may have; their number is never 0, so no id is.
const TENANTS: u32 = u32::MAX >> INDEX_BITS;

/// What a slot holds: the number of its latest tenant, and the object while that one lives.
struct Cell<T> {
    tenant: u32,
    object: Option<T>,
}

type Slot<T> = RankedLock<Cell<T>>;

/// A table of objects, each under its own lock.
pub struct SlotTable<T> {
    slots: BlockTable<Slot<T>>,
    /// The class of the objects' locks.
    class: Class,
    /// Held to add slots, never around one.
    growth: RankedLock<()>,
    /// The slot the next search begins at.
    next: AtomicUsize,
    /// The objects in the table and the inserts on their way into a slot; above the slots only
    /// by inserts that wait for the growth or were refused it.
    live: AtomicUsize,
    /// Slots that had all their tenants.
    retired: AtomicUsize,
    /// The tenants a slot may have ([`TENANTS`]; fewer in a test).
    tenants: u32,
}

impl<T> SlotTable<T> {
    /// An empty table whose objects' locks are of `class`. Its slots come with its objects.
    pub fn new(class: Class) -> Self {
        Self::with_tenants(class, TENANTS)
    }

    fn with_tenants(class: Class, tenants: u32) -> Self {
        Self {
            slots: BlockTable::with_blocks(SLOTS / BLOCK),
            class,
            growth: RankedLock::new(Class::Registry, ()),
            next: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            retired: AtomicUsize::new(0),
            tenants,
        }
    }

    /// The slot `id` lies in and the tenant it names there.
    fn slot(&self, id: u32) -> Option<(&Slot<T>, u32)> {
        let slot = self.slots.get(id as usize % SLOTS)?;
        Some((slot, id >> INDEX_BITS)).filter(|&(_, tenant)| tenant != 0)
    }

    /// The slots that hold an object or may still get one.
    fn usable(&self) -> usize {
        self.slots.len().saturating_sub(self.retired.load(Ordering::Acquire))
    }

    /// Puts `value` into a free slot and returns its id; `None` when the heap refuses the table
    /// more slots, or it has all it may have.
    pub fn insert(&self, value: T) -> Option<u32> {
        // Counted before it is placed: from here on one free slot is this insert's share, so the
        // search ends — at whichever slot it finds free first. An add and a take-back, not a
        // compare-and-swap loop: the cursor beside it is written by every other insert (board,
        // 2026-12-01: such a neighbour starves the loop).
        let before = self.live.fetch_add(1, Ordering::AcqRel);
        if before >= self.usable() && !self.grow_for(before) {
            self.live.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        loop {
            let index = self.next.fetch_add(1, Ordering::Relaxed) % self.slots.len();
            let Some(slot) = self.slots.get(index) else { continue };
            let mut cell = slot.lock();
            if cell.object.is_none() && cell.tenant < self.tenants {
                cell.tenant += 1;
                cell.object = Some(value);
                return Some(cell.tenant << INDEX_BITS | index as u32);
            }
        }
    }

    /// Adds a block of slots, unless another insert did meanwhile; whether the insert that
    /// counted `before` others now has a slot.
    fn grow_for(&self, before: usize) -> bool {
        let _growing = self.growth.lock();
        if before < self.usable() {
            return true;
        }
        let mut key = self.slots.len();
        for _ in 0..BLOCK {
            // The heap is asked for the block's first slot; the others lie in it.
            let grown = self.slots.grow(crate::kheap::admits, || {
                let slot = RankedLock::new(self.class, Cell { tenant: 0, object: None });
                slot.set_key(key);
                key += 1;
                slot
            });
            if grown.is_err() {
                return false;
            }
        }
        before < self.usable()
    }

    /// Runs `f` on the object `id` names, under its lock; `None` when `id` names nothing.
    pub fn with<R>(&self, id: u32, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        let (slot, tenant) = self.slot(id)?;
        let mut cell = slot.lock();
        if cell.tenant != tenant {
            return None;
        }
        cell.object.as_mut().map(f)
    }

    /// Takes the object `id` names out of the table.
    pub fn remove(&self, id: u32) -> Option<T> {
        let (slot, tenant) = self.slot(id)?;
        let mut cell = slot.lock();
        if cell.tenant != tenant || cell.object.is_none() {
            return None;
        }
        self.vacate(&mut cell)
    }

    /// Takes the object out of `cell`, which holds one.
    fn vacate(&self, cell: &mut Cell<T>) -> Option<T> {
        // The slot of a last tenant is retired before the count says one is free: an insert
        // between the two asks for a slot more than it needs, never for one that is not there.
        if cell.tenant >= self.tenants {
            self.retired.fetch_add(1, Ordering::AcqRel);
        }
        self.live.fetch_sub(1, Ordering::AcqRel);
        cell.object.take()
    }

    /// Takes every object `gone` names out of the table and hands it to `taken`, after its
    /// slot's lock is released. Returns how many.
    pub fn remove_if(&self, mut gone: impl FnMut(&T) -> bool, mut taken: impl FnMut(T)) -> usize {
        let mut count = 0;
        for slot in self.slots.iter() {
            let removed = {
                let mut cell = slot.lock();
                if cell.object.as_ref().is_some_and(&mut gone) {
                    self.vacate(&mut cell)
                } else {
                    None
                }
            };
            if let Some(value) = removed {
                count += 1;
                taken(value);
            }
        }
        count
    }

    /// Runs `f` on every object, one lock at a time.
    pub fn each(&self, mut f: impl FnMut(&mut T)) {
        for slot in self.slots.iter() {
            if let Some(value) = slot.lock().object.as_mut() {
                f(value);
            }
        }
    }

    /// Objects in the table.
    pub fn len(&self) -> usize {
        self.live.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kheap::refusal::PoolRefuses;
    use alloc::vec::Vec;

    fn table() -> SlotTable<u32> {
        SlotTable::new(Class::Ipc)
    }

    #[test]
    fn ids_differ_and_name_their_objects() {
        let t = table();
        let a = t.insert(10).expect("a");
        let b = t.insert(20).expect("b");
        assert_ne!(a, b);
        assert_eq!(t.with(a, |v| *v), Some(10));
        assert_eq!(t.with(b, |v| *v), Some(20));
        assert_eq!(t.len(), 2);
    }

    /// Past the 64 it was once made for: every id keeps naming its own object.
    #[test]
    fn the_table_grows_with_its_objects() {
        let t = table();
        let ids: Vec<u32> = (0..1000).map(|v| t.insert(v).expect("insert")).collect();
        assert_eq!(t.len(), 1000);
        for (v, &id) in ids.iter().enumerate() {
            assert_eq!(t.with(id, |x| *x), Some(v as u32));
        }
    }

    #[test]
    fn test_reject_an_insert_the_heap_has_no_slots_for() {
        let t = table();
        let kept: Vec<u32> = (0..BLOCK as u32).map(|v| t.insert(v).expect("insert")).collect();
        {
            let _pool = PoolRefuses::new();
            assert_eq!(t.insert(9), None);
            assert_eq!(t.len(), BLOCK, "a refused insert takes its count back");
            // A free slot needs no heap.
            assert_eq!(t.remove(kept[5]), Some(5));
            assert!(t.insert(9).is_some());
        }
        assert!(t.insert(10).is_some(), "the heap has room again");
    }

    #[test]
    fn test_reject_a_stale_id_after_its_slot_is_reused() {
        let t = table();
        let old = t.insert(1).expect("old");
        assert_eq!(t.remove(old), Some(1));
        assert_eq!(t.remove(old), None, "a second removal finds nothing");
        assert_eq!(t.with(old, |v| *v), None);
        // Fill the block: the old id's slot has a new tenant under another id.
        let ids: Vec<u32> = (0..BLOCK as u32).map(|v| t.insert(v).expect("insert")).collect();
        assert!(ids.iter().any(|&id| id as usize % SLOTS == old as usize % SLOTS));
        assert!(!ids.contains(&old));
        assert_eq!(t.with(old, |v| *v), None, "the freed id names nothing");
        assert_eq!(t.remove(old), None);
        assert_eq!(t.len(), BLOCK);
    }

    #[test]
    fn test_reject_an_id_no_insert_gave() {
        let t = table();
        assert_eq!(t.with(0, |v| *v), None);
        let id = t.insert(1).expect("insert");
        assert_ne!(id, 0);
        // The slot's index alone, a slot that does not exist, a tenant that is not there yet.
        for wrong in [id % SLOTS as u32, id + BLOCK as u32, id + SLOTS as u32, u32::MAX] {
            assert_eq!(t.with(wrong, |v| *v), None);
            assert_eq!(t.remove(wrong), None);
        }
        assert_eq!(t.len(), 1);
    }

    /// A slot that had all its tenants gets no other: the table takes new slots instead, and no
    /// id is given twice.
    #[test]
    fn a_slot_is_retired_after_its_last_tenant() {
        let t: SlotTable<u32> = SlotTable::with_tenants(Class::Ipc, 3);
        let mut seen = Vec::new();
        for v in 0..10 * BLOCK as u32 {
            let id = t.insert(v).expect("a retired slot is replaced");
            assert_eq!(t.with(id, |x| *x), Some(v));
            assert_eq!(t.remove(id), Some(v));
            seen.push(id);
        }
        assert_eq!(t.len(), 0);
        assert!(t.slots.len() > 3 * BLOCK && t.slots.len() <= 4 * BLOCK);
        let given = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), given);
        assert!(seen.iter().all(|&id| t.with(id, |_| ()).is_none()));
    }

    #[test]
    fn a_full_block_minus_one_still_finds_the_free_slot() {
        let t = table();
        let ids: Vec<u32> = (0..BLOCK as u32).map(|v| t.insert(v).expect("insert")).collect();
        // One slot is freed and refilled over and over: each tenant has an id of its own.
        let mut victim = ids[3];
        let mut seen = alloc::vec![victim];
        for round in 0..100u32 {
            assert!(t.remove(victim).is_some());
            let again = t.insert(round).expect("the one free slot is found");
            assert!(!seen.contains(&again));
            assert_eq!(t.with(victim, |v| *v), None);
            assert_eq!(t.with(again, |v| *v), Some(round));
            seen.push(again);
            victim = again;
        }
        assert_eq!(
            (t.len(), t.slots.len()),
            (BLOCK, BLOCK),
            "a free slot is used before a new one"
        );
    }

    /// Four threads insert, keep some and remove the rest beside each other, on slots that are
    /// retired after four tenants: every insert finds a slot while the table grows under it, and
    /// no id is issued twice.
    #[test]
    fn inserts_beside_removals_and_growth_issue_no_id_twice() {
        let t: SlotTable<u32> = SlotTable::with_tenants(Class::Ipc, 4);
        let ids: Vec<u32> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4u32)
                .map(|thread| {
                    let t = &t;
                    scope.spawn(move || {
                        let mut seen = Vec::new();
                        for round in 0..2000 {
                            let value = thread * 10_000 + round;
                            let id = t.insert(value).expect("insert");
                            if round % 16 != 0 {
                                assert_eq!(t.remove(id), Some(value));
                            }
                            seen.push(id);
                        }
                        seen
                    })
                })
                .collect();
            threads.into_iter().flat_map(|thread| thread.join().expect("thread")).collect()
        });
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
        assert_eq!(t.len(), 4 * 125);
        assert_eq!(ids.iter().filter(|&&id| t.with(id, |_| ()).is_some()).count(), 4 * 125);
    }

    #[test]
    fn removal_by_a_predicate_hands_out_what_it_took() {
        let t = table();
        for v in 0..6 {
            let _ = t.insert(v);
        }
        let mut taken = Vec::new();
        assert_eq!(t.remove_if(|v| v % 2 == 0, |v| taken.push(v)), 3);
        taken.sort_unstable();
        assert_eq!(taken, [0, 2, 4]);
        assert_eq!(t.len(), 3);
        let mut left = Vec::new();
        t.each(|v| left.push(*v));
        left.sort_unstable();
        assert_eq!(left, [1, 3, 5]);
    }
}
