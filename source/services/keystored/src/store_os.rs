// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: keystored (os-lite) persistence — the statefsd-backed store with Integrity
//!   envelopes (TASK-0025 step 4). There is no memory fallback (RFC-0139): what an answer of
//!   the store means is `crate::store`'s, this file is the store itself
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; moved out of os_stub.rs)
//! TEST_COVERAGE: The rules in tests/store_contract.rs, codec proofs in
//!   tests/state_record_contract.rs (host); end-to-end via QEMU device-key persist ladder
//!
//! WRITE PATH (Integrity floor, `/state/keystore/*`): every put is a
//! read-modify-write — read the stored record, learn its seq (legacy raw or
//! missing = none), seal with seq = last_seen + 1 (`keystored/state_record`
//! meta), put. One bounded retry on a rollback race; statefsd's replay-fed
//! tracker stays authoritative. Reads accept envelope v1 AND pre-migration
//! legacy raw bytes (deterministic, no panic).
//!
//! SECURITY INVARIANTS:
//! - Never log entropy bytes or private key material
//! - Keys scoped to the kernel-provided `sender_service_id`
//!
//! ADR: docs/adr/0017-service-architecture.md

#[cfg(test)]
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use nexus_ipc::KernelClient;
use statefs::client::StatefsClient;
use statefs::StatefsError;

use crate::os_stub::emit_line;
use crate::protocol::MAX_KEY_LEN;
use crate::state_record;
use crate::store::Backend;

const STATEFS_KEY_PREFIX: &str = "/state/keystore/";

/// What keystored's store stands on: statefsd. A map only in this crate's own unit tests.
pub(crate) enum OsBackend {
    Statefs(StatefsStore),
    #[cfg(test)]
    Memory(BTreeMap<(u64, Vec<u8>), Vec<u8>>),
}

/// keystored's store on the OS.
pub(crate) type KeyStore = crate::store::KeyStore<OsBackend>;

/// Opens the store. Without a route to statefsd there is none, and every op says so; a first
/// look for the device key that failed is said, and is not "no key".
pub(crate) fn open() -> KeyStore {
    let backend = StatefsStore::new().map(OsBackend::Statefs);
    if backend.is_some() {
        emit_line("keystored: statefs backend ok");
    } else {
        emit_line("keystored: no state store (every op unavailable)");
    }
    let (store, failed) = KeyStore::open(backend);
    if let Some(err) = failed {
        emit_step_fail("keystored: device key not read err=", err);
    }
    store
}

/// A store over a map, for this crate's unit tests.
#[cfg(test)]
pub(crate) fn open_memory() -> KeyStore {
    KeyStore::open(Some(OsBackend::Memory(BTreeMap::new()))).0
}

/// Reads the device key from statefsd again (the persistence proof after a reboot, and the
/// look of an op that needs a key keystored's first look came too early for).
pub(crate) fn reload_device_key(store: &mut KeyStore) -> Result<Option<[u8; 32]>, StatefsError> {
    let reloaded = store.reload_device_key();
    emit_line(match reloaded {
        Ok(Some(_)) => "keystored: reload from statefs ok",
        Ok(None) => "keystored: reload from statefs (not found)",
        Err(_) => "keystored: reload from statefs err",
    });
    reloaded
}

impl Backend for OsBackend {
    fn get(&mut self, sender: u64, key: &[u8]) -> Result<Option<Vec<u8>>, StatefsError> {
        match self {
            Self::Statefs(store) => store.get(sender, key),
            #[cfg(test)]
            Self::Memory(map) => Ok(map.get(&(sender, key.to_vec())).cloned()),
        }
    }

    fn put(&mut self, sender: u64, key: &[u8], value: &[u8]) -> Result<(), StatefsError> {
        match self {
            Self::Statefs(store) => store.put(sender, key, value),
            #[cfg(test)]
            Self::Memory(map) => {
                map.insert((sender, key.to_vec()), value.to_vec());
                Ok(())
            }
        }
    }

    fn delete(&mut self, sender: u64, key: &[u8]) -> Result<bool, StatefsError> {
        match self {
            Self::Statefs(store) => store.delete(sender, key),
            #[cfg(test)]
            Self::Memory(map) => Ok(map.remove(&(sender, key.to_vec())).is_some()),
        }
    }

    fn load_device_key(&mut self) -> Result<Option<[u8; 32]>, StatefsError> {
        match self {
            Self::Statefs(store) => store.load_device_key(),
            #[cfg(test)]
            Self::Memory(_) => Ok(None),
        }
    }

    fn store_device_key(&mut self, seed: &[u8; 32]) -> Result<(), StatefsError> {
        match self {
            Self::Statefs(store) => store.store_device_key(seed),
            #[cfg(test)]
            Self::Memory(_) => Ok(()),
        }
    }

    fn checkpoint(&mut self) -> Result<(), StatefsError> {
        match self {
            Self::Statefs(store) => store.checkpoint(),
            #[cfg(test)]
            Self::Memory(_) => Ok(()),
        }
    }
}

pub(crate) struct StatefsStore {
    client: StatefsClient,
    /// Last seq this writer wrote per path. Statefsd's tracker keeps the
    /// high-water mark across DELETEs, so a re-put must not re-learn its seq
    /// from the (now missing) stored value alone — that sealed seq 1 forever
    /// and every re-put of a deleted scoped key was denied as a rollback
    /// (QEMU regression 2026-08-15: `envelope deny …/6b31 status=10` loop).
    seq_cache: statefs::writer::SeqCache,
}

impl StatefsStore {
    pub(crate) fn new() -> Option<Self> {
        // keystored -> statefsd over the declared slots init pins (TASK-0324 P4f-2).
        use nexus_service_topology::slots::keystored as topo;
        const STATEFS_SEND_SLOT: u32 = topo::STATEFSD.send;
        const REPLY_RECV_SLOT: u32 = topo::REPLY.recv;
        const REPLY_SEND_SLOT: u32 = topo::REPLY.send;
        let client = KernelClient::new_with_slots(STATEFS_SEND_SLOT, REPLY_RECV_SLOT).ok()?;
        let reply = KernelClient::new_with_slots(REPLY_SEND_SLOT, REPLY_RECV_SLOT).ok()?;
        let client = StatefsClient::from_clients(client, reply);
        Some(Self { client, seq_cache: statefs::writer::SeqCache::new() })
    }

    fn get(&mut self, sender_service_id: u64, key: &[u8]) -> Result<Option<Vec<u8>>, StatefsError> {
        let path = self.key_path(sender_service_id, key)?;
        self.record(&path)
    }

    /// What an Integrity-class record holds; `None` if there is none.
    pub(crate) fn record(&mut self, path: &str) -> Result<Option<Vec<u8>>, StatefsError> {
        match self.client.get(path) {
            Ok(value) => {
                // Envelope v1 or legacy raw bytes — both stay readable.
                let (payload, _seq) = state_record::open_scoped(&value)?;
                Ok(Some(payload.to_vec()))
            }
            Err(StatefsError::NotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn put(
        &mut self,
        sender_service_id: u64,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), StatefsError> {
        let path = self.key_path(sender_service_id, key)?;
        self.put_integrity(&path, state_record::PURPOSE_SCOPED, value)
    }

    fn delete(&mut self, sender_service_id: u64, key: &[u8]) -> Result<bool, StatefsError> {
        let path = self.key_path(sender_service_id, key)?;
        self.remove(&path)
    }

    /// Deletes a record; `false` if there was none.
    pub(crate) fn remove(&mut self, path: &str) -> Result<bool, StatefsError> {
        match self.client.delete(path) {
            Ok(()) => Ok(true),
            Err(StatefsError::NotFound) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// At most `limit` paths that start with `prefix`. The store's answer has a fixed size and
    /// does not say when it was cut.
    pub(crate) fn paths(&mut self, prefix: &str, limit: u16) -> Result<Vec<String>, StatefsError> {
        self.client.list(prefix, limit)
    }

    /// Puts every record into both regions of the disk (RFC-0139): `Ok` only after the store
    /// compacted and verified. A store that runs in memory refuses.
    pub(crate) fn checkpoint(&mut self) -> Result<(), StatefsError> {
        let done = self.client.checkpoint();
        if let Err(err) = done {
            emit_persist_step_fail("checkpoint", err);
        }
        done
    }

    fn load_device_key(&mut self) -> Result<Option<[u8; 32]>, StatefsError> {
        match self.client.get(state_record::DEVICE_KEY_PATH) {
            Ok(bytes) => {
                let (seed, _seq) = state_record::open_device_key(&bytes)?;
                Ok(Some(seed))
            }
            Err(StatefsError::NotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn store_device_key(&mut self, key_bytes: &[u8; 32]) -> Result<(), StatefsError> {
        self.put_integrity(
            state_record::DEVICE_KEY_PATH,
            state_record::PURPOSE_DEVICE_KEY,
            key_bytes,
        )
    }

    /// Read-modify-write an Integrity-class record (see module header):
    /// seq = max(stored envelope seq, last seq we wrote) + 1. The cache leg
    /// is what keeps delete -> re-put monotonic (a DELETE removes the stored
    /// value but never statefsd's high-water mark).
    pub(crate) fn put_integrity(
        &mut self,
        path: &str,
        purpose: &str,
        value: &[u8],
    ) -> Result<(), StatefsError> {
        let mut retried = false;
        loop {
            let stored = match self.client.get(path) {
                Ok(bytes) => match statefs::writer::open_stored(&bytes) {
                    Ok(stored) => stored.seq(),
                    Err(err) => {
                        emit_persist_step_fail("open", err);
                        return Err(err);
                    }
                },
                // `Damaged`: the store knows that it lost this record (RFC-0139). A read must
                // say so; a write is what replaces it, and there is no stored seq to go on from.
                Err(StatefsError::NotFound | StatefsError::Damaged) => None,
                Err(err) => {
                    emit_persist_step_fail("get", err);
                    return Err(err);
                }
            };
            let seq = self.seq_cache.next_for(path, stored);
            let ts = nexus_abi::nsec().unwrap_or(0);
            let sealed = match statefs::writer::seal_integrity(
                path,
                seq,
                state_record::SUBJECT,
                purpose,
                ts,
                value,
            ) {
                Ok(sealed) => sealed,
                Err(err) => {
                    emit_persist_step_fail("seal", err);
                    return Err(err);
                }
            };
            match self.client.put_status(path, &sealed) {
                Ok(()) => {
                    self.seq_cache.note_written(path, seq);
                    return Ok(());
                }
                Err((StatefsError::RollbackDetected, _)) if !retried => {
                    // Raced statefsd's high-water mark: re-read once, re-seal.
                    retried = true;
                }
                Err((err, status)) => {
                    emit_persist_step_fail("put", err);
                    emit_persist_put_status(status);
                    return Err(err);
                }
            }
        }
    }

    fn key_path(&self, sender_service_id: u64, key: &[u8]) -> Result<String, StatefsError> {
        if key.is_empty() || key.len() > MAX_KEY_LEN {
            return Err(StatefsError::KeyTooLong);
        }
        let mut path = String::with_capacity(STATEFS_KEY_PREFIX.len() + 16 + 1 + key.len() * 2);
        path.push_str(STATEFS_KEY_PREFIX);
        push_hex_u64(&mut path, sender_service_id);
        path.push('/');
        push_hex_bytes(&mut path, key);
        if path.len() > statefs::MAX_KEY_LEN {
            return Err(StatefsError::KeyTooLong);
        }
        Ok(path)
    }
}

fn push_hex_u64(out: &mut String, value: u64) {
    for shift in (0..16).rev() {
        let nibble = ((value >> (shift * 4)) & 0xF) as u8;
        let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
        out.push(ch as char);
    }
}

fn push_hex_bytes(out: &mut String, bytes: &[u8]) {
    for byte in bytes {
        let high = (byte >> 4) & 0xF;
        let low = byte & 0xF;
        out.push(if high < 10 { (b'0' + high) as char } else { (b'a' + (high - 10)) as char });
        out.push(if low < 10 { (b'0' + low) as char } else { (b'a' + (low - 10)) as char });
    }
}

/// The raw wire status behind a refused put (`0xfe` = no reply, `0xfd` =
/// undecodable reply, `0xff` = request encode).
fn emit_persist_put_status(status: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = *b"keystored: persist put status=0x00";
    let n = buf.len();
    buf[n - 2] = HEX[(status >> 4) as usize];
    buf[n - 1] = HEX[(status & 0xf) as usize];
    if let Ok(text) = core::str::from_utf8(&buf) {
        emit_line(text);
    }
}

/// One bounded witness per failed integrity-put step (`get|open|seal|put`)
/// with the stable error label — a `keygen status=<n>` alone hid WHICH leg
/// of the persist failed for weeks.
fn emit_persist_step_fail(step: &str, err: StatefsError) {
    emit_parts(&[
        b"keystored: persist FAIL step=",
        step.as_bytes(),
        b" err=",
        err.label().as_bytes(),
    ]);
}

/// `what` and the error's stable label, as one line.
fn emit_step_fail(what: &str, err: StatefsError) {
    emit_parts(&[what.as_bytes(), err.label().as_bytes()]);
}

fn emit_parts(parts: &[&[u8]]) {
    let mut buf = [0u8; 96];
    let mut len = 0usize;
    for part in parts {
        let n = part.len().min(buf.len() - len);
        buf[len..len + n].copy_from_slice(&part[..n]);
        len += n;
    }
    if let Ok(text) = core::str::from_utf8(&buf[..len]) {
        emit_line(text);
    }
}
