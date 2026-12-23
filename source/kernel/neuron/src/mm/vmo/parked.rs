// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the end of a memory object (RFC-0100 §1) and device tenure's part of it (ADR-0109,
//! RFC-0134, TASK-0377). `destroy` frees an object nobody holds and nobody maps — or, when it
//! was named to a device that has no steward at that moment, PARKS it: the slot keeps the
//! object, no id reaches it, and its frames stay out of the pool (the device may still write
//! them; there is no IOMMU). `claimed` is the walk of a claim: every parked object stops
//! waiting for the claimed device, and one that waits for no other is freed. The rule is
//! `crate::device_tenure` (pure, host-tested); who is a steward is `mm::devices`. A child module
//! of `vmo`: it reaches the table directly and keeps `vmo.rs` under the ratchet.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rule and a model of this table on the host (`device_tenure`); QEMU
//!   `KSELFTEST: device tenure ok (`
//! INVARIANTS: free or park is decided from the unclaimed word read in the SAME hold of the
//!   table that takes or parks the object; a walk step is its own hold and frees only while it
//!   reads the device claimed in that hold; frames go to the pool with the table lock dropped;
//!   parking changes a slot in place — it allocates nothing and cannot fail.

use alloc::vec::Vec;

use super::{frame_pool, Block, Slot, VmoError, VmoId, VmoKind, VmoObject, TABLE};
use crate::device_tenure::{after_claim, dispose, Disposal};
use crate::dma_reach::DeviceId;
use crate::mm::devices;

/// How an object ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Ended {
    /// Its frames are back in the pool: the object's bytes (0 for a `Fixed` one).
    Freed(usize),
    /// Parked for its devices: the bytes its frames keep out of the pool. Nothing was freed.
    Parked(usize),
}

impl Ended {
    /// The bytes this end freed; `None` for a parked object — a caller that counts what went
    /// back to the pool counts nothing of it.
    #[must_use]
    pub fn freed(self) -> Option<usize> {
        match self {
            Ended::Freed(bytes) => Some(bytes),
            Ended::Parked(_) => None,
        }
    }
}

/// Destroy: the id answers no more, and the frames go back to the pool (a `Fixed` object frees
/// nothing) — unless the object was named to a device that has no steward now (ADR-0109): then
/// it is parked, in its slot, until the claim. That no capability is held to it and no address
/// space maps it the object answers itself, in this hold of the table (`Held`, `Mapped`
/// otherwise) — so neither a capability nor a mapping outlives its object to name the next one
/// that gets the id. What the caller counts is what this hold did, not what a second look at
/// the id would find.
pub fn destroy(id: VmoId) -> Result<Ended, VmoError> {
    let object = {
        let mut table = TABLE.lock();
        let slot = table.objects.get_mut(id.checked_sub(1).ok_or(VmoError::NoSuchObject)? as usize);
        let slot = slot.ok_or(VmoError::NoSuchObject)?;
        let object = slot.live().ok_or(VmoError::NoSuchObject)?;
        let counts = object.held.as_ref();
        if counts.is_some_and(|held| held.any() > 0) {
            return Err(VmoError::Held);
        }
        if counts.is_some_and(|held| held.mapped() > 0) {
            return Err(VmoError::Mapped);
        }
        // Who has no steward is read in the hold that takes or parks the object: a claim's walk
        // passes this slot in a hold of its own, before or after this one, never across it. A
        // `Fixed` object holds no frame of the pool's: nothing of it could wait.
        let fate = match object.kind {
            VmoKind::Fixed => Disposal::Free,
            _ => dispose(object.named, devices::unclaimed()),
        };
        match (core::mem::replace(slot, Slot::Free), fate) {
            (Slot::Live(object), Disposal::Park(waiting)) => {
                let bytes = object.committed();
                *slot = Slot::Parked(object, waiting);
                return Ok(Ended::Parked(bytes));
            }
            (Slot::Live(object), Disposal::Free) => object,
            (other, _) => {
                *slot = other;
                return Err(VmoError::NoSuchObject);
            }
        }
    };
    release(id, &object);
    Ok(Ended::Freed(if object.kind == VmoKind::Fixed { 0 } else { object.len }))
}

/// The frames of an object that left the table go back to the pool, with no lock held.
fn release(id: VmoId, object: &VmoObject) {
    frame_pool::free_blocks(&object.blocks);
    if let Some(pages) = &object.lazy {
        // The committed pages' frames and the store's (ADR-0087: the records die with it).
        for pa in pages.frames().chain(pages.store_frames()) {
            frame_pool::free(Block { base: pa, order: 0 });
        }
        // The pager's slots of its swapped pages are told free (ADR-0088).
        let slots: Vec<u32> = pages.swapped_slots().collect();
        crate::mm::swap::dropped(id, &slots);
    }
}

/// The device has no steward any more: what still waits for it is the next claim's.
struct Over;

/// One step of the walk for `dev`, inside the caller's hold of the table: the object that
/// waited for `dev` alone, out of the table and the caller's to free, or `None`. An object is
/// freed only while the device reads claimed in this hold: it was parked in a hold that read
/// the device unclaimed, so a claim came after its end — whichever claim this walk belongs to.
fn step(slot: &mut Slot, dev: DeviceId) -> Result<Option<VmoObject>, Over> {
    let waiting = match slot {
        Slot::Parked(_, waiting) if waiting.contains(dev) => *waiting,
        _ => return Ok(None),
    };
    if devices::unclaimed().contains(dev) {
        return Err(Over);
    }
    match after_claim(waiting, dev) {
        Disposal::Park(rest) => {
            if let Slot::Parked(_, waiting) = slot {
                *waiting = rest;
            }
            Ok(None)
        }
        Disposal::Free => match core::mem::replace(slot, Slot::Free) {
            Slot::Parked(object, _) => Ok(Some(object)),
            other => {
                *slot = other;
                Ok(None)
            }
        },
    }
}

/// The walk of a claim of `dev`, whose unclaimed state the claim ended BEFORE this call: every
/// parked object stops waiting for `dev`, and one that waits for no other device is freed.
/// Returns the bytes and the objects freed. One slot to a hold of the table, the frames freed
/// between two holds: an object that ends beside the walk reads the device claimed and is
/// freed by its own `destroy`, so none is parked behind the walk.
pub fn claimed(dev: DeviceId) -> (usize, usize) {
    let (mut bytes, mut objects) = (0usize, 0usize);
    let mut index = 0usize;
    loop {
        let found = {
            let mut table = TABLE.lock();
            let Some(slot) = table.objects.get_mut(index) else { break };
            step(slot, dev)
        };
        match found {
            Ok(None) => {}
            Ok(Some(object)) => {
                release(index as VmoId + 1, &object);
                bytes += object.committed();
                objects += 1;
            }
            Err(Over) => break,
        }
        index += 1;
    }
    (bytes, objects)
}

/// `(parked objects, bytes their frames keep out of the pool)`.
pub fn stats() -> (usize, usize) {
    let table = TABLE.lock();
    table.objects.iter().fold((0, 0), |(objects, bytes), slot| match slot {
        Slot::Parked(object, _) => (objects + 1, bytes + object.committed()),
        Slot::Free | Slot::Live(_) => (objects, bytes),
    })
}
