// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: whose frame generation is open (TASK-0366 P2, RFC-0124) — an arena scope is a
//! property of the THREAD that opened it. While the process had one thread, "a scope is open"
//! and "the caller opened it" were the same fact, and the allocator placed every allocation
//! made during a scope in the arena. With threads they are not: a worker that allocates while
//! the UI thread builds a frame would get arena memory, and the scope's reset two frames later
//! would free it under the worker. So each region's scope names its thread, and only that
//! thread's allocations are placed in it; everyone else's are the base heap's, as if no scope
//! were open.
//!
//! One atomic word per region, read without the heap's lock: a thread that owns no scope —
//! every thread but one, most of the time — never takes the lock to learn that.
//!
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the unit tests below (host): `test_reject_arena_placement_from_another_thread`
//! ADR: docs/adr/0065-app-host-frame-phase-allocates-from-a-generation-arena.md

use core::sync::atomic::{AtomicU32, Ordering};

use crate::generation::{Generations, Place, Region};

/// The thread each region's open scope belongs to (`0`: none is open). Thread ids are never 0.
pub(crate) struct ScopeOwners {
    of: [AtomicU32; Region::COUNT],
}

impl ScopeOwners {
    pub(crate) const fn none() -> Self {
        Self { of: [const { AtomicU32::new(0) }; Region::COUNT] }
    }

    /// Thread `me` opens `region`'s scope — or its next generation, if the open one is its own.
    /// `false`: another thread's scope is open there; nothing changes, and the caller's frame
    /// is built on the base heap.
    pub(crate) fn open(&self, region: Region, me: u32) -> bool {
        if me == 0 {
            return false;
        }
        match self.of[region.index()].compare_exchange(0, me, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => true,
            Err(holder) => holder == me,
        }
    }

    /// Whether `region`'s open scope is `me`'s.
    pub(crate) fn holds(&self, region: Region, me: u32) -> bool {
        me != 0 && self.of[region.index()].load(Ordering::Acquire) == me
    }

    /// Thread `me` ends its scope of `region`. `false`: the scope is not its own (another
    /// thread's, or none is open) and stays as it is.
    pub(crate) fn end(&self, region: Region, me: u32) -> bool {
        me != 0
            && self.of[region.index()]
                .compare_exchange(me, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    /// Whether `me` has a scope open at all — the question an allocation asks before it takes
    /// the heap's lock for the arena.
    pub(crate) fn any(&self, me: u32) -> bool {
        me != 0 && self.of.iter().any(|owner| owner.load(Ordering::Acquire) == me)
    }

    /// Where an allocation of thread `me` goes: into the arena of a region whose open scope is
    /// its own, the base heap otherwise (no such scope, or a spill). UNDER THE HEAP'S LOCK.
    pub(crate) fn place(
        &self,
        gens: &mut [Generations; Region::COUNT],
        me: u32,
        size: usize,
        align: usize,
    ) -> Place {
        for (owner, pair) in self.of.iter().zip(gens.iter_mut()) {
            if me != 0 && owner.load(Ordering::Acquire) == me {
                if let Place::Arena(addr) = pair.place(size, align) {
                    return Place::Arena(addr);
                }
            }
        }
        Place::BaseHeap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UI: u32 = 7;
    const WORKER: u32 = 9;

    fn gens() -> [Generations; Region::COUNT] {
        let mut gens = [Generations::empty(); Region::COUNT];
        for (idx, pair) in gens.iter_mut().enumerate() {
            pair.init(0x1000 + idx * 0x1000, 2048);
        }
        gens
    }

    /// A thread that allocates while ANOTHER thread's scope is open gets the base heap: the
    /// arena's cursor does not move for it, it can neither open nor end that scope, and once
    /// the owner ended it nobody is placed there.
    #[test]
    fn test_reject_arena_placement_from_another_thread() {
        let (owners, mut gens) = (ScopeOwners::none(), gens());
        assert!(owners.open(Region::Emit, UI));
        gens[Region::Emit.index()].open();
        assert!(matches!(owners.place(&mut gens, UI, 64, 8), Place::Arena(_)));
        let used = gens[Region::Emit.index()].peak();

        assert!(!owners.any(WORKER));
        assert_eq!(owners.place(&mut gens, WORKER, 64, 8), Place::BaseHeap);
        assert_eq!(gens[Region::Emit.index()].peak(), used, "the arena moved for a stranger");
        assert!(!owners.open(Region::Emit, WORKER), "a second thread opened an open scope");
        assert!(!owners.end(Region::Emit, WORKER), "a stranger ended the scope");
        assert!(owners.holds(Region::Emit, UI));

        gens[Region::Emit.index()].close();
        assert!(owners.end(Region::Emit, UI));
        assert_eq!(owners.place(&mut gens, UI, 64, 8), Place::BaseHeap);
        assert!(owners.open(Region::Emit, WORKER), "an ended scope is free for the next thread");
    }

    /// The regions are owned one by one: a thread building layout beside the one emitting is
    /// placed in its own region only.
    #[test]
    fn two_threads_hold_one_region_each() {
        let (owners, mut gens) = (ScopeOwners::none(), gens());
        assert!(owners.open(Region::Emit, UI) && owners.open(Region::Layout, WORKER));
        for pair in &mut gens {
            pair.open();
        }
        let Place::Arena(ui) = owners.place(&mut gens, UI, 64, 8) else {
            panic!("the owner was not placed");
        };
        let Place::Arena(worker) = owners.place(&mut gens, WORKER, 64, 8) else {
            panic!("the owner was not placed");
        };
        assert!((0x1000..0x2000).contains(&ui) && (0x2000..0x3000).contains(&worker));
    }

    /// The owner may open again — the next generation of its own scope — and no thread has
    /// id 0.
    #[test]
    fn the_owner_opens_again_and_nobody_is_thread_zero() {
        let owners = ScopeOwners::none();
        assert!(owners.open(Region::Layout, UI) && owners.open(Region::Layout, UI));
        assert!(!owners.open(Region::Emit, 0) && !owners.any(0) && !owners.holds(Region::Emit, 0));
        assert!(!owners.end(Region::Emit, 0));
    }
}
