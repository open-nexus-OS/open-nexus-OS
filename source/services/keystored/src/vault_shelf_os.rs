// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The vault's records in the state store (RFC-0138): the items by id, and each
//!   user's credential copies and attempts — the OS side of `Shelf` and `UserShelf`
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; the paths are `vault::places`)
//! TEST_COVERAGE: The rules over a fake of this store in tests/vault_contract.rs and
//!   tests/vault_user_contract.rs; this file by the QEMU lane's vault markers
//!
//! INVARIANTS:
//!   - Items (part 1's contract): a store that refuses this service for good ends the use of
//!     the disk for this start, and every put says so by its `persisted` byte. A store that
//!     fails once refuses the one op.
//!   - A user's records have no memory side at all. Absent is the store's NOT_FOUND; a record
//!     that lies there and is not what was written, or that the store says it lost, is
//!     unreadable; everything else — refused, not mounted, failed — is an error.
//!   - Once the item side lost its disk, no user record is read: the items it would list are
//!     not all the items, and "no password" must not be concluded beside them.
//!
//! ADR: docs/adr/0117-secrets-live-in-one-process-used-by-a-service-or-revealed-to-a-person.md

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use statefs::StatefsError;

use crate::os_stub::emit_line;
use crate::state_record::PURPOSE_VAULT;
use crate::store_os::StatefsStore;
use crate::vault::credential::{Found, Slot, UserId, UserShelf};
use crate::vault::{places, Kept, Shelf, ShelfError};

/// A record lies there and is not what was written.
fn damaged(err: StatefsError) -> bool {
    matches!(
        err,
        StatefsError::IntegrityViolation | StatefsError::RollbackDetected | StatefsError::Corrupted
    )
}

/// Writes a record. A damaged one in its place goes first: it would refuse every later write, and
/// with the counter's place the whole vault.
fn place(disk: &mut StatefsStore, path: &str, record: &[u8]) -> Result<(), StatefsError> {
    match disk.put_integrity(path, PURPOSE_VAULT, record) {
        Err(err) if damaged(err) => {
            disk.remove(path)?;
            disk.put_integrity(path, PURPOSE_VAULT, record)
        }
        done => done,
    }
}

/// The records on the disk, and the items that could not get there, for this start.
pub(crate) struct DiskShelf {
    /// `None` = the store refuses this service: every item is for this start.
    disk: Option<StatefsStore>,
    memory: BTreeMap<u32, Vec<u8>>,
    /// The counter, when the disk did not take it.
    next: u32,
}

impl DiskShelf {
    pub(crate) fn new() -> Self {
        Self { disk: StatefsStore::new(), memory: BTreeMap::new(), next: 0 }
    }

    /// What the disk said; `None` = there is none to ask (any more).
    fn ask<T>(
        &mut self,
        what: impl FnOnce(&mut StatefsStore) -> Result<T, StatefsError>,
    ) -> Option<Result<T, StatefsError>> {
        let answer = what(self.disk.as_mut()?);
        if matches!(answer, Err(StatefsError::AccessDenied)) {
            emit_line("keystored: vault for this start only (the store refuses)");
            self.disk = None;
            return None;
        }
        Some(answer)
    }

    /// The disk for a user's record, or the refusal: there is no other place for one.
    fn user_disk(&mut self) -> Result<&mut StatefsStore, ShelfError> {
        self.disk.as_mut().ok_or(ShelfError)
    }
}

impl Shelf for DiskShelf {
    fn read(&mut self, id: u32) -> Result<Option<Vec<u8>>, ShelfError> {
        if let Some(record) = self.memory.get(&id) {
            return Ok(Some(record.clone()));
        }
        match self.ask(|disk| disk.record(&places::item_path(id))) {
            None => Ok(None),
            Some(Ok(record)) => Ok(record),
            // It is there and is not what was written: empty bytes are no record, so the core
            // counts it and takes the item for absent.
            Some(Err(err)) if damaged(err) => Ok(Some(Vec::new())),
            Some(Err(_)) => Err(ShelfError),
        }
    }

    fn write(&mut self, id: u32, record: &[u8]) -> Result<Kept, ShelfError> {
        let path = places::item_path(id);
        if let Some(Ok(())) = self.ask(|disk| place(disk, &path, record)) {
            // The disk has it now: an older form kept for this start must not hide it.
            self.memory.remove(&id);
            return Ok(Kept::Disk);
        }
        self.memory.insert(id, record.to_vec());
        Ok(Kept::ThisStart)
    }

    fn remove(&mut self, id: u32) -> Result<(), ShelfError> {
        let had = self.memory.remove(&id).is_some();
        match self.ask(|disk| disk.remove(&places::item_path(id))) {
            None | Some(Ok(_)) => Ok(()),
            Some(Err(_)) if had => Ok(()),
            Some(Err(_)) => Err(ShelfError),
        }
    }

    fn ids(&mut self) -> Result<Vec<u32>, ShelfError> {
        let mut ids: Vec<u32> = self.memory.keys().copied().collect();
        match self.ask(|disk| places::find(|prefix, limit| disk.paths(prefix, limit))) {
            None => {}
            Some(Ok(on_disk)) => ids.extend(on_disk),
            Some(Err(_)) => return Err(ShelfError),
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    fn next(&mut self) -> Result<u32, ShelfError> {
        let on_disk = match self.ask(|disk| disk.record(places::NEXT_PATH)) {
            None | Some(Ok(None)) => 0,
            // A counter that is not one: the core counts from the items' own ids then.
            Some(Ok(Some(bytes))) => bytes.try_into().map_or(0, u32::from_le_bytes),
            Some(Err(err)) if damaged(err) => 0,
            Some(Err(_)) => return Err(ShelfError),
        };
        Ok(on_disk.max(self.next))
    }

    fn set_next(&mut self, next: u32) -> Result<Kept, ShelfError> {
        self.next = next;
        Ok(match self.ask(|disk| place(disk, places::NEXT_PATH, &next.to_le_bytes())) {
            Some(Ok(())) => Kept::Disk,
            _ => Kept::ThisStart,
        })
    }
}

impl UserShelf for DiskShelf {
    fn slot(&mut self, user: &UserId, slot: Slot) -> Result<Found, ShelfError> {
        match self.user_disk()?.record(&places::user_path(user, slot)) {
            Ok(Some(bytes)) => Ok(Found::Bytes(bytes)),
            // The mounted disk's NOT_FOUND: a store that is not mounted says `Unavailable`.
            Ok(None) => Ok(Found::Absent),
            Err(err) if damaged(err) || err == StatefsError::Damaged => Ok(Found::Unreadable),
            Err(_) => Err(ShelfError),
        }
    }

    fn set_slot(&mut self, user: &UserId, slot: Slot, bytes: &[u8]) -> Result<(), ShelfError> {
        let path = places::user_path(user, slot);
        place(self.user_disk()?, &path, bytes).map_err(|_| ShelfError)
    }

    fn clear_slot(&mut self, user: &UserId, slot: Slot) -> Result<(), ShelfError> {
        let path = places::user_path(user, slot);
        self.user_disk()?.remove(&path).map(|_| ()).map_err(|_| ShelfError)
    }

    fn checkpoint(&mut self) -> Result<(), ShelfError> {
        self.user_disk()?.checkpoint().map_err(|_| ShelfError)
    }
}
