// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The vault's OS half (RFC-0138): the dispatch of its ops, entropy from rngd, the
//!   device key, policyd's answer, the clock, the derivation's memory, the active user from
//!   sessiond, and the lines
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; the wire is `nexus_wire::vault`)
//! TEST_COVERAGE: The core in tests/vault_contract.rs and tests/vault_user_contract.rs; this
//!   half by `SELFTEST: vault item use ok`, `SELFTEST: vault use denied ok` and the lane's
//!   password markers
//!
//! INVARIANTS:
//!   - No line carries a label, a user, an id's owner, a byte of a part or a length of a
//!     password: counts, classes, kdf parameters and times.
//!   - The request frame is the loop's one buffer and is wiped after the handler; the answer
//!     and the value it is built from are wiped when they drop. Nothing here copies a request.
//!   - The derivation's memory lives in the host of ONE request: reserved before the attempt is
//!     counted, wiped by the derivation, and gone with the request if it was not used.
//!   - The device key is made for a put and for a password that is set, never for a question:
//!     whoever asks for an item or proves a password on a device whose key is gone gets no new
//!     identity out of it.
//!   - The clock never goes back: a reading that fails or is older than the last one is the
//!     last one (a wait cannot end early by it, a grant cannot grow younger).
//!
//! ADR: docs/adr/0117-secrets-live-in-one-process-used-by-a-service-or-revealed-to-a-person.md

use alloc::format;
use alloc::vec::Vec;

use nexus_service_topology::slots::keystored as topo;
use nexus_wire::vault::user as wire_user;
use nexus_wire::{sessiond, vault as wire};
use zeroize::Zeroizing;

use crate::device_key_os::{self as device_key, DeviceKeyPair};
use crate::os_stub::emit_line;
use crate::store_os::KeyStore;
use crate::vault::kdf::{self, Params, Scratch, KEY_LEN, SALT_LEN};
use crate::vault::{Host, Line, ProofHost, Shelf, Vault, VaultError};
use crate::vault_shelf_os::DiskShelf;

/// At most so many lines about records that do not open, per start.
const UNREADABLE_LINES: u32 = 4;

/// The vault and what it needs from one start to the next request.
pub(crate) struct VaultService {
    vault: Vault,
    shelf: DiskShelf,
    /// The active user's id, empty while nobody is logged in.
    user: Vec<u8>,
    /// The last reading of the kernel's clock.
    clock_ns: u64,
    opened: bool,
    /// The sum of the counters the last stats line had.
    said: u32,
    unreadable_said: u32,
}

impl VaultService {
    pub(crate) fn new() -> Self {
        Self {
            vault: Vault::new(),
            shelf: DiskShelf::new(),
            user: Vec::new(),
            clock_ns: 0,
            opened: false,
            said: 0,
            unreadable_said: 0,
        }
    }

    /// A push of sessiond's: who is active now. Another user ends every reveal grant.
    pub(crate) fn on_session(&mut self, frame: &[u8]) {
        if let Some(user) = sessiond::decode_active_user(frame) {
            if self.user != user {
                self.vault.session_changed();
            }
            self.user.clear();
            self.user.extend_from_slice(user);
        }
    }

    /// When the oldest grant ends: the loop's declared deadline.
    pub(crate) fn grant_deadline(&self) -> Option<u64> {
        self.vault.grant_deadline()
    }

    /// The loop found the deadline due at `now_ns`.
    pub(crate) fn on_grant_deadline(&mut self, now_ns: u64) {
        self.clock_ns = self.clock_ns.max(now_ns);
        self.vault.expire(self.clock_ns);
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
        let makes_key = op == wire::OP_ITEM_PUT || op == wire::OP_USER_SET;
        let clock_ns = self.clock_ns;
        let mut host = OsHost { pair, store, makes_key, clock_ns, scratch: None };
        let done = self.run(&mut host, sender, op, frame, &mut value);
        self.clock_ns = host.clock_ns;
        // A reservation the op did not use ends here, with the request.
        drop(host);
        let (status, len) = match done {
            Ok(len) => (wire::STATUS_OK, len),
            Err((status, len)) => (status, len),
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
    ) -> Result<usize, Refusal> {
        const MALFORMED: Refusal = (wire::STATUS_MALFORMED, 0);
        const UNAVAILABLE: Refusal = (wire::STATUS_UNAVAILABLE, 0);
        let (vault, shelf, user) = (&mut self.vault, &mut self.shelf, self.user.as_slice());
        match op {
            wire::OP_ITEM_PUT => {
                let req = wire::decode_item_put(frame).ok_or(MALFORMED)?;
                let stored = vault.put(host, shelf, sender, user, &req);
                let stored = stored.map_err(|err| refusal(err, value))?;
                let bytes = wire::encode_put_value(stored.id, stored.persisted());
                value[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            wire::OP_ITEM_USE => {
                let id = wire::decode_item_use(frame).ok_or(MALFORMED)?;
                let part = vault.use_part(host, shelf, sender, id);
                let part = part.map_err(|err| refusal(err, value))?;
                wire::encode_use_value(part.kind(), part.bytes(), value).ok_or(UNAVAILABLE)
            }
            wire::OP_ITEM_DEL => {
                let id = wire::decode_item_del(frame).ok_or(MALFORMED)?;
                vault.delete(host, shelf, sender, id).map_err(|err| refusal(err, value))?;
                Ok(0)
            }
            wire::OP_USER_STATE => {
                let name = wire_user::decode_user_state(frame).ok_or(MALFORMED)?;
                let state = vault.user_state(host, shelf, sender, user, name);
                let (state, wait_s) = state.map_err(|err| refusal(err, value))?;
                let bytes = wire_user::encode_state_value(state, wait_s);
                value[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            wire::OP_USER_SET => {
                let req = wire_user::decode_user_set(frame).ok_or(MALFORMED)?;
                let done = vault.user_set(host, shelf, sender, user, &req);
                done.map_err(|err| refusal(err, value))?;
                // `persisted`: a password is set on the disk or not at all.
                value[0] = 1;
                Ok(1)
            }
            wire::OP_PROVE => {
                let req = wire_user::decode_prove(frame).ok_or(MALFORMED)?;
                let grant = vault.prove(host, shelf, sender, user, &req);
                let mut grant = grant.map_err(|err| refusal(err, value))?;
                value[..wire_user::GRANT_LEN].copy_from_slice(grant.bytes());
                grant.wipe();
                Ok(wire_user::GRANT_LEN)
            }
            wire::OP_ITEM_REVEAL => {
                let (id, grant) = wire_user::decode_item_reveal(frame).ok_or(MALFORMED)?;
                let part = vault.reveal(host, shelf, sender, user, id, &grant);
                let part = part.map_err(|err| refusal(err, value))?;
                wire_user::encode_reveal_value(part.kind(), part.bytes(), value).ok_or(UNAVAILABLE)
            }
            wire::OP_LOGIN_CHECK => {
                let req = wire_user::decode_login_check(frame).ok_or(MALFORMED)?;
                let done = vault.login_check(host, shelf, sender, &req);
                done.map_err(|err| refusal(err, value))?;
                Ok(0)
            }
            wire::OP_ITEM_LIST => {
                let after = wire_user::decode_item_list(frame).ok_or(MALFORMED)?;
                let listed = vault.list(host, shelf, sender, user, after);
                let listed = listed.map_err(|err| refusal(err, value))?;
                let mut entries = Vec::with_capacity(listed.entries.len());
                for entry in &listed.entries {
                    let (id, kind, flags) = (entry.id, entry.kind, entry.flags);
                    entries.push(wire_user::ListEntry { id, kind, flags, label: &entry.label });
                }
                wire_user::encode_list_value(listed.more, &entries, value).ok_or(UNAVAILABLE)
            }
            _ => Err((wire::STATUS_UNSUPPORTED, 0)),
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
        let sum = counters
            .used
            .wrapping_add(counters.refused)
            .wrapping_add(counters.revealed)
            .wrapping_add(counters.wrong);
        if sum > 0 && sum >= self.said.saturating_mul(2) {
            self.said = sum;
            let items = self.shelf.ids().map_or(0, |ids| ids.len());
            emit_line(&format!(
                "keystored: vault stats (items={items} use={} reveal={} refused={} wrong={})",
                counters.used, counters.revealed, counters.refused, counters.wrong
            ));
        }
    }
}

/// A refusal's status and the length of the value it carries (a wait's seconds, or nothing).
type Refusal = (u8, usize);

fn refusal(err: VaultError, value: &mut [u8; wire::MAX_VALUE_LEN]) -> Refusal {
    match err {
        VaultError::Wrong { wait_s } | VaultError::Wait { wait_s } => {
            value[..4].copy_from_slice(&wait_s.to_le_bytes());
            (err.status(), 4)
        }
        _ => (err.status(), 0),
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

/// What the vault's core asks of the system, for one request.
struct OsHost<'a> {
    pair: &'a mut DeviceKeyPair,
    store: &'a mut KeyStore,
    /// Whether a device without a key gets one now.
    makes_key: bool,
    /// The last reading of the clock; the service takes it back after the request.
    clock_ns: u64,
    /// The derivation's memory between its reservation and its use.
    scratch: Option<Scratch>,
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

impl ProofHost for OsHost<'_> {
    fn now_ns(&mut self) -> u64 {
        if let Ok(now) = nexus_abi::nsec() {
            self.clock_ns = self.clock_ns.max(now);
        }
        self.clock_ns
    }

    fn reserve(&mut self, params: Params) -> bool {
        // The old reservation goes first: two at once would be more than the heap's half.
        self.scratch = None;
        self.scratch = Scratch::reserve(params);
        self.scratch.is_some()
    }

    fn stretch(
        &mut self,
        password: &[u8],
        salt: &[u8; SALT_LEN],
        params: Params,
    ) -> Option<Zeroizing<[u8; KEY_LEN]>> {
        kdf::stretch(self.scratch.take()?, password, salt, params)
    }

    fn say(&mut self, line: Line) {
        emit_line(&format!("{line}"));
    }
}
