// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The world the vault's part-2 contract tests run in: a scripted host (entropy, the
//!   device key, policyd, a clock, a derivation that is a hash) and one store for items and
//!   users that can refuse, cut, lose its disk and forget — all values synthetic
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: used by every module of tests/vault_user_contract.rs

use std::collections::{BTreeMap, BTreeSet};

use keystored::vault::credential::{Found, Slot, UserId, UserShelf};
use keystored::vault::kdf::{Params, KEY_LEN, SALT_LEN};
use keystored::vault::reveal::{Listed, CAP_LIST, CAP_REVEAL};
use keystored::vault::user::{CAP_CREDENTIAL, CAP_LOGIN, CAP_PROVE};
use keystored::vault::{
    Host, Kept, Line, ProofHost, PutRequest, Shelf, ShelfError, Vault, VaultError, CAP_STORE,
    CAP_USE,
};
use nexus_wire::vault::user::{Grant, LoginCheck, Prove, Purpose, UserSet, UserState};
use nexus_wire::vault::Readers;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Proves at the login screen.
pub const GREETER: u64 = 0x61;
/// Stores items, proves, sets the password, lists and reveals.
pub const SETTINGS: u64 = 0x51;
/// Holds every right Settings holds for showing: a second sender for the same user.
pub const VAULT_APP: u64 = 0x91;
/// Checks a login.
pub const SESSIOND: u64 = 0x71;
/// Reads use parts.
pub const WIFI: u64 = 0x81;
/// Holds nothing.
pub const OTHER: u64 = 0x99;

pub const USER: &[u8] = b"CANARY-USER-ada";
pub const OTHER_USER: &[u8] = b"CANARY-USER-bob";
pub const PASSWORD: &[u8] = b"CANARY-PASSWORD correct horse";
pub const NEW_PASSWORD: &[u8] = b"CANARY-PASSWORD battery staple";
pub const WRONG_PASSWORD: &[u8] = b"CANARY-PASSWORD wrong guess";
pub const LABEL: &[u8] = b"CANARY-LABEL";
pub const REVEAL: &[u8] = b"CANARY-REVEAL passphrase as typed";
pub const USE: &[u8] = b"CANARY-USE-0123456789abcdef-part";

pub const SEC: u64 = 1_000_000_000;
const MS: u64 = 1_000_000;

pub struct FakeHost {
    pub entropy: bool,
    state: u64,
    pub signature: Option<[u8; 64]>,
    pub allowed: Vec<(u64, &'static str)>,
    pub now_ns: u64,
    /// What one derivation at the floor takes; more memory and passes take longer.
    pub floor_ms: u64,
    /// The most memory a reservation gets.
    pub memory_kib: u32,
    reserved: Option<Params>,
    /// Every derivation that ran, by its parameters.
    pub stretched: Vec<Params>,
    pub lines: Vec<Line>,
}

impl FakeHost {
    fn new() -> Self {
        let showing = [CAP_PROVE, CAP_LIST, CAP_REVEAL];
        let mut allowed = vec![
            (GREETER, CAP_PROVE),
            (SETTINGS, CAP_STORE),
            (SETTINGS, CAP_CREDENTIAL),
            (SESSIOND, CAP_LOGIN),
            (WIFI, CAP_USE),
        ];
        allowed.extend(showing.map(|cap| (SETTINGS, cap)));
        allowed.extend(showing.map(|cap| (VAULT_APP, cap)));
        Self {
            entropy: true,
            state: 0x9E37_79B9_7F4A_7C15,
            signature: Some([0x42; 64]),
            allowed,
            now_ns: 1000 * SEC,
            floor_ms: 300,
            memory_kib: u32::MAX,
            reserved: None,
            stretched: Vec::new(),
            lines: Vec::new(),
        }
    }
}

impl Host for FakeHost {
    fn random(&mut self, out: &mut [u8]) -> bool {
        if !self.entropy {
            return false;
        }
        for byte in out.iter_mut() {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            *byte = self.state as u8;
        }
        true
    }

    fn device_signature(&mut self, _label: &[u8]) -> Option<[u8; 64]> {
        self.signature
    }

    fn allows(&mut self, sender: u64, cap: &str) -> bool {
        self.allowed.iter().any(|(s, c)| *s == sender && *c == cap)
    }
}

impl ProofHost for FakeHost {
    fn now_ns(&mut self) -> u64 {
        self.now_ns
    }

    fn reserve(&mut self, params: Params) -> bool {
        self.reserved = (params.m_kib() <= self.memory_kib).then_some(params);
        self.reserved.is_some()
    }

    /// A hash instead of Argon2id: every input decides the output, and it costs nothing. The
    /// clock moves as the real one would.
    fn stretch(
        &mut self,
        password: &[u8],
        salt: &[u8; SALT_LEN],
        params: Params,
    ) -> Option<Zeroizing<[u8; KEY_LEN]>> {
        if self.reserved.take() != Some(params) {
            return None;
        }
        self.stretched.push(params);
        let scale = u64::from(params.m_kib()) * u64::from(params.t());
        self.now_ns += self.floor_ms * MS * scale / (19_456 * 2);
        let mut hasher = Sha256::new();
        hasher.update(password);
        hasher.update(salt);
        hasher.update(params.m_kib().to_le_bytes());
        hasher.update([params.t()]);
        Some(Zeroizing::new(hasher.finalize().into()))
    }

    fn say(&mut self, line: Line) {
        self.lines.push(line);
    }
}

/// One write the store took, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wrote {
    Item(u32),
    Counter,
    Slot(Slot),
    Cleared(Slot),
    Checkpoint,
}

/// The state store: the items and every user's records.
#[derive(Clone)]
pub struct FakeStore {
    pub items: BTreeMap<u32, Vec<u8>>,
    pub next: u32,
    pub slots: BTreeMap<([u8; 32], Slot), Vec<u8>>,
    /// Slots where something lies that is not what was written.
    pub unreadable: BTreeSet<([u8; 32], Slot)>,
    /// False: the users' side fails (not mounted, refused, an I/O error).
    pub answers: bool,
    /// Where an item's write lands.
    pub item_kept: Kept,
    /// This slot's write fails.
    pub refuses_slot: Option<Slot>,
    pub checkpoints: bool,
    /// The power goes after so many more writes: that one and every later one fail.
    pub writes_left: Option<usize>,
    /// The item side loses its disk when it is asked for its ids: it answers with nothing,
    /// and — as the real store does from then on — the users' side fails.
    pub loses_disk_at_ids: bool,
    pub wrote: Vec<Wrote>,
}

impl FakeStore {
    pub fn new() -> Self {
        Self {
            items: BTreeMap::new(),
            next: 0,
            slots: BTreeMap::new(),
            unreadable: BTreeSet::new(),
            answers: true,
            item_kept: Kept::Disk,
            refuses_slot: None,
            checkpoints: true,
            writes_left: None,
            loses_disk_at_ids: false,
            wrote: Vec::new(),
        }
    }

    /// One write: refused once the power is gone.
    fn takes(&mut self, what: Wrote) -> Result<(), ShelfError> {
        match &mut self.writes_left {
            Some(0) => return Err(ShelfError),
            Some(left) => *left -= 1,
            None => {}
        }
        self.wrote.push(what);
        Ok(())
    }

    fn users(&self) -> Result<(), ShelfError> {
        if self.answers {
            Ok(())
        } else {
            Err(ShelfError)
        }
    }

    pub fn slot_bytes(&self, user: &[u8], slot: Slot) -> Option<Vec<u8>> {
        self.slots.get(&(*UserId::of(user).digest(), slot)).cloned()
    }

    pub fn put_slot(&mut self, user: &[u8], slot: Slot, bytes: &[u8]) {
        self.slots.insert((*UserId::of(user).digest(), slot), bytes.to_vec());
    }

    pub fn damage(&mut self, user: &[u8], slot: Slot) {
        self.unreadable.insert((*UserId::of(user).digest(), slot));
    }

    pub fn drop_slot(&mut self, user: &[u8], slot: Slot) {
        self.slots.remove(&(*UserId::of(user).digest(), slot));
    }
}

impl Shelf for FakeStore {
    fn read(&mut self, id: u32) -> Result<Option<Vec<u8>>, ShelfError> {
        Ok(self.items.get(&id).cloned())
    }

    fn write(&mut self, id: u32, record: &[u8]) -> Result<Kept, ShelfError> {
        self.takes(Wrote::Item(id))?;
        self.items.insert(id, record.to_vec());
        Ok(self.item_kept)
    }

    fn remove(&mut self, id: u32) -> Result<(), ShelfError> {
        self.items.remove(&id);
        Ok(())
    }

    fn ids(&mut self) -> Result<Vec<u32>, ShelfError> {
        if self.loses_disk_at_ids {
            self.answers = false;
            return Ok(Vec::new());
        }
        Ok(self.items.keys().copied().collect())
    }

    fn next(&mut self) -> Result<u32, ShelfError> {
        Ok(self.next)
    }

    fn set_next(&mut self, next: u32) -> Result<Kept, ShelfError> {
        self.takes(Wrote::Counter)?;
        self.next = next;
        Ok(Kept::Disk)
    }
}

impl UserShelf for FakeStore {
    fn slot(&mut self, user: &UserId, slot: Slot) -> Result<Found, ShelfError> {
        self.users()?;
        let key = (*user.digest(), slot);
        if self.unreadable.contains(&key) {
            return Ok(Found::Unreadable);
        }
        Ok(self.slots.get(&key).map_or(Found::Absent, |bytes| Found::Bytes(bytes.clone())))
    }

    fn set_slot(&mut self, user: &UserId, slot: Slot, bytes: &[u8]) -> Result<(), ShelfError> {
        self.users()?;
        if self.refuses_slot == Some(slot) {
            return Err(ShelfError);
        }
        self.takes(Wrote::Slot(slot))?;
        let key = (*user.digest(), slot);
        self.unreadable.remove(&key);
        self.slots.insert(key, bytes.to_vec());
        Ok(())
    }

    fn clear_slot(&mut self, user: &UserId, slot: Slot) -> Result<(), ShelfError> {
        self.users()?;
        self.takes(Wrote::Cleared(slot))?;
        let key = (*user.digest(), slot);
        self.unreadable.remove(&key);
        self.slots.remove(&key);
        Ok(())
    }

    fn checkpoint(&mut self) -> Result<(), ShelfError> {
        self.users()?;
        if !self.checkpoints {
            return Err(ShelfError);
        }
        self.takes(Wrote::Checkpoint)
    }
}

/// A started keystored: its vault, its store, its host, and who is logged in.
pub struct World {
    pub vault: Vault,
    pub store: FakeStore,
    pub host: FakeHost,
    pub active: Vec<u8>,
}

/// The refusal of an answer whose good side has no `Debug` (a grant, a part).
pub fn refused<T>(answer: Result<T, VaultError>) -> VaultError {
    match answer {
        Ok(_) => panic!("it must be refused"),
        Err(err) => err,
    }
}

impl World {
    /// A fresh device with `USER` logged in.
    pub fn new() -> Self {
        Self::over(FakeStore::new())
    }

    /// A start of keystored over what `store` holds: no grant, no wait's end, a new clock.
    pub fn over(mut store: FakeStore) -> Self {
        store.writes_left = None;
        store.wrote.clear();
        Self { vault: Vault::new(), store, host: FakeHost::new(), active: USER.to_vec() }
    }

    /// keystored starts again: the store stays, everything in memory is gone.
    pub fn restart(self) -> Self {
        Self::over(self.store)
    }

    pub fn pass(&mut self, seconds: u64) {
        self.host.now_ns += seconds * SEC;
        self.vault.expire(self.host.now_ns);
    }

    /// sessiond's push: another user is active (or nobody, with an empty name).
    pub fn switch_to(&mut self, user: &[u8]) {
        if self.active != user {
            self.vault.session_changed();
        }
        self.active = user.to_vec();
    }

    /// Stores an item with both parts as Settings, owned by the active user.
    pub fn put(&mut self) -> u32 {
        self.put_parts(USE, REVEAL)
    }

    pub fn put_parts(&mut self, use_part: &[u8], reveal: &[u8]) -> u32 {
        let readers = Readers::new(&[WIFI]).unwrap();
        let req = PutRequest { kind: 1, readers, label: LABEL, use_part, reveal };
        self.vault.put(&mut self.host, &mut self.store, SETTINGS, &self.active, &req).unwrap().id
    }

    pub fn used(&mut self, id: u32) -> Result<Vec<u8>, VaultError> {
        let part = self.vault.use_part(&mut self.host, &mut self.store, WIFI, id)?;
        Ok(part.bytes().to_vec())
    }

    pub fn state_as(&mut self, sender: u64, user: &[u8]) -> Result<(UserState, u32), VaultError> {
        self.vault.user_state(&mut self.host, &mut self.store, sender, &self.active, user)
    }

    pub fn state(&mut self, user: &[u8]) -> (UserState, u32) {
        self.state_as(GREETER, user).unwrap()
    }

    pub fn set_as(&mut self, sender: u64, grant: Grant, new: &[u8]) -> Result<(), VaultError> {
        let req = UserSet { grant, new };
        self.vault.user_set(&mut self.host, &mut self.store, sender, &self.active, &req)
    }

    /// Settings sets, changes or removes the active user's password.
    pub fn set(&mut self, grant: Grant, new: &[u8]) -> Result<(), VaultError> {
        self.set_as(SETTINGS, grant, new)
    }

    pub fn prove(
        &mut self,
        sender: u64,
        purpose: Purpose,
        user: &[u8],
        password: &[u8],
    ) -> Result<Grant, VaultError> {
        let req = Prove { purpose, user, password };
        self.vault.prove(&mut self.host, &mut self.store, sender, &self.active, &req)
    }

    /// The greeter proves `USER`'s password for a login.
    pub fn login_grant(&mut self, password: &[u8]) -> Result<Grant, VaultError> {
        self.prove(GREETER, Purpose::Login, USER, password)
    }

    /// Settings proves the active user's password for a reveal.
    pub fn reveal_grant(&mut self, password: &[u8]) -> Result<Grant, VaultError> {
        let user = self.active.clone();
        self.prove(SETTINGS, Purpose::Reveal, &user, password)
    }

    pub fn reveal(&mut self, sender: u64, id: u32, grant: &Grant) -> Result<Vec<u8>, VaultError> {
        let (host, store) = (&mut self.host, &mut self.store);
        let part = self.vault.reveal(host, store, sender, &self.active, id, grant)?;
        Ok(part.bytes().to_vec())
    }

    pub fn list(&mut self, sender: u64, after: u32) -> Result<Listed, VaultError> {
        self.vault.list(&mut self.host, &mut self.store, sender, &self.active, after)
    }

    pub fn login(
        &mut self,
        sender: u64,
        user: &[u8],
        grant: Grant,
        prover: u64,
    ) -> Result<(), VaultError> {
        let req = LoginCheck { user, grant, prover };
        self.vault.login_check(&mut self.host, &mut self.store, sender, &req)
    }

    /// The wrong attempts in a row as the store has them.
    pub fn tries(&self, user: &[u8]) -> Option<Vec<u8>> {
        self.store.slot_bytes(user, Slot::Tries)
    }

    /// `USER` has `PASSWORD`, and one item with both parts lies under it.
    pub fn with_password() -> (Self, u32) {
        let mut world = Self::new();
        let id = world.put();
        world.set(Grant::NONE, PASSWORD).unwrap();
        world.host.lines.clear();
        world.store.wrote.clear();
        (world, id)
    }
}
