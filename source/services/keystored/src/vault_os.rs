// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The vault's OS half (RFC-0138 part 1): the records in the state store, entropy from
//!   rngd, the device key, policyd's answer, the active user from sessiond, and the two lines
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; the wire is `nexus_wire::vault`)
//! TEST_COVERAGE: The core in tests/vault_contract.rs; this half by `SELFTEST: vault item use
//!   ok` and `SELFTEST: vault use denied ok`
//!
//! INVARIANTS:
//!   - No line carries a label, a user, an id's owner or a byte of a part: counts and classes.
//!   - A store that refuses this service for good ends the use of the disk for this start, and
//!     every put says so. A store that fails once refuses the one op: the item it was about may
//!     well be on the disk.
//!   - The device key is made for a put only. Whoever asks for an item of a key that is gone gets
//!     no new identity out of it.
//!
//! ADR: docs/adr/0117-secrets-live-in-one-process-used-by-a-service-or-revealed-to-a-person.md

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use nexus_service_topology::slots::keystored as topo;
use nexus_wire::{sessiond, vault as wire};
use statefs::StatefsError;
use zeroize::Zeroizing;

use crate::device_key_os::{self as device_key, DeviceKeyPair};
use crate::os_stub::emit_line;
use crate::state_record::PURPOSE_VAULT;
use crate::store_os::{KeyStore, StatefsStore};
use crate::vault::{places, Host, Kept, Shelf, ShelfError, Vault, VaultError};

/// At most so many lines about records that do not open, per start.
const UNREADABLE_LINES: u32 = 4;

/// The vault and what it needs from one start to the next request.
pub(crate) struct VaultService {
    vault: Vault,
    shelf: DiskShelf,
    /// The active user's id, empty while nobody is logged in.
    user: Vec<u8>,
    opened: bool,
    /// The sum of the counters the last stats line had.
    said: u32,
    unreadable_said: u32,
}

impl VaultService {
    pub(crate) fn new() -> Self {
        Self {
            vault: Vault::new(),
            shelf: DiskShelf { disk: StatefsStore::new(), memory: BTreeMap::new(), next: 0 },
            user: Vec::new(),
            opened: false,
            said: 0,
            unreadable_said: 0,
        }
    }

    /// A push of sessiond's: who is active now.
    pub(crate) fn on_session(&mut self, frame: &[u8]) {
        if let Some(user) = sessiond::decode_active_user(frame) {
            self.user.clear();
            self.user.extend_from_slice(user);
        }
    }

    /// Answers one of the vault's ops (`wire::OP_ITEM_PUT` and up).
    pub(crate) fn handle(
        &mut self,
        pair: &mut DeviceKeyPair,
        store: &mut KeyStore,
        sender: u64,
        op: u8,
        frame: &[u8],
    ) -> Zeroizing<Vec<u8>> {
        let mut value = Zeroizing::new([0u8; wire::MAX_VALUE_LEN]);
        let mut host = OsHost { pair, store, makes_key: op == wire::OP_ITEM_PUT };
        let done = self.run(&mut host, sender, op, frame, &mut value);
        let (status, len) = match done {
            Ok(len) => (wire::STATUS_OK, len),
            Err(status) => (status, 0),
        };
        self.lines(status == wire::STATUS_OK);
        let mut out = Zeroizing::new(Vec::from([0u8; wire::RSP_MAX_LEN]));
        let len = wire::encode_rsp(op, status, &value[..len], &mut out).unwrap_or(0);
        out.truncate(len);
        out
    }

    /// Runs the op; its answer's value is in `value`, so many bytes of it.
    fn run(
        &mut self,
        host: &mut OsHost<'_>,
        sender: u64,
        op: u8,
        frame: &[u8],
        value: &mut [u8; wire::MAX_VALUE_LEN],
    ) -> Result<usize, u8> {
        let shelf = &mut self.shelf;
        match op {
            wire::OP_ITEM_PUT => {
                let req = wire::decode_item_put(frame).ok_or(wire::STATUS_MALFORMED)?;
                let stored = self.vault.put(host, shelf, sender, &self.user, &req);
                let stored = stored.map_err(VaultError::status)?;
                let bytes = wire::encode_put_value(stored.id, stored.persisted());
                value[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            wire::OP_ITEM_USE => {
                let id = wire::decode_item_use(frame).ok_or(wire::STATUS_MALFORMED)?;
                let part = self.vault.use_part(host, shelf, sender, id);
                let part = part.map_err(VaultError::status)?;
                wire::encode_use_value(part.kind(), part.bytes(), value)
                    .ok_or(wire::STATUS_UNAVAILABLE)
            }
            wire::OP_ITEM_DEL => {
                let id = wire::decode_item_del(frame).ok_or(wire::STATUS_MALFORMED)?;
                self.vault.delete(host, shelf, sender, id).map_err(VaultError::status)?;
                Ok(0)
            }
            _ => Err(wire::STATUS_UNSUPPORTED),
        }
    }

    /// The vault is said once, with its first op that went well; its counters whenever their sum
    /// has doubled, so that nobody fills the log by asking.
    fn lines(&mut self, well: bool) {
        let counters = self.vault.counters();
        if well && !self.opened {
            self.opened = true;
            let items = self.shelf.ids().map_or(0, |ids| ids.len());
            emit_line(&format!("keystored: vault ready (items={items} root=software)"));
        }
        if counters.unreadable > self.unreadable_said && self.unreadable_said < UNREADABLE_LINES {
            self.unreadable_said = counters.unreadable;
            emit_line(&format!("keystored: vault item unreadable (n={})", counters.unreadable));
        }
        let sum = counters.used.wrapping_add(counters.refused);
        if sum > 0 && sum >= self.said.saturating_mul(2) {
            self.said = sum;
            let items = self.shelf.ids().map_or(0, |ids| ids.len());
            emit_line(&format!(
                "keystored: vault stats (items={items} use={} refused={})",
                counters.used, counters.refused
            ));
        }
    }
}

/// Subscribes to sessiond's pushes. Sent once, nothing waits: sessiond starts later and drains
/// its queue then; the pushes are a member of the loop's waitset. Without it an item has no
/// owner's name, which is what an item stored before a login has.
pub(crate) fn watch_session() {
    let sent = nexus_abi::cap_clone(topo::SESSION_WATCH.send).is_ok_and(|channel| {
        let mut req = [0u8; 4];
        sessiond::encode_watch_req(&mut req);
        let sent = nexus_ipc::exchange::send_with_cap(topo::SESSIOND.send, &req, channel).is_ok();
        if !sent {
            let _ = nexus_abi::cap_close(channel);
        }
        sent
    });
    if !sent {
        emit_line("keystored: session watch refused");
    }
}

/// What the vault's core asks of the system.
struct OsHost<'a> {
    pair: &'a mut DeviceKeyPair,
    store: &'a mut KeyStore,
    /// Whether a device without a key gets one now.
    makes_key: bool,
}

impl Host for OsHost<'_> {
    fn random(&mut self, out: &mut [u8]) -> bool {
        let Some(bytes) = device_key::request_entropy_from_rngd(out.len()) else { return false };
        if bytes.len() != out.len() {
            return false;
        }
        out.copy_from_slice(&bytes);
        true
    }

    fn device_signature(&mut self, label: &[u8]) -> Option<[u8; 64]> {
        let held = if self.makes_key {
            let entropy = device_key::request_entropy_from_rngd;
            device_key::ensure(self.pair, self.store, entropy).is_ok()
        } else {
            device_key::held(self.pair, self.store).unwrap_or(false)
        };
        held.then(|| self.pair.sign(label)).flatten()
    }

    fn allows(&mut self, sender: u64, cap: &str) -> bool {
        crate::policy_os::policyd_allows(sender, cap.as_bytes())
    }
}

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

/// The records on the disk, and those that could not get there, for this start.
struct DiskShelf {
    /// `None` = the store refuses this service: everything is for this start.
    disk: Option<StatefsStore>,
    memory: BTreeMap<u32, Vec<u8>>,
    /// The counter, when the disk did not take it.
    next: u32,
}

impl DiskShelf {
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
