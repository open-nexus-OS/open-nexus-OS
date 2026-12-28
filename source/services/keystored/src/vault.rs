// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The vault's core (RFC-0138): items with a `use` part a named service works with and
//!   a `reveal` part a person may see again — pure, over traits the OS half fills. Part 1 is
//!   in this file; the login password and what it opens are in `user`, `reveal` and below
//! OWNERS: @runtime
//! STATUS: Functional (core only; the OS half — statefs shelf, rngd, policyd, the dispatch
//!   line — is not in this module)
//! API_STABILITY: Unstable (service-internal); the stored form is stable, see `record`, `seal`,
//!   `credential`
//! TEST_COVERAGE: tests/vault_contract.rs (part 1: every reject, ids, bounds, reopen, the
//!   canary), tests/vault_user_contract.rs and tests/vault_user_cut.rs (part 2); unit tests
//!   in the child modules
//!
//! PUBLIC API:
//!   - Host: entropy, the device key's signature, policyd's answer
//!   - Shelf: the records by id and the id counter (statefs, or memory for this start)
//!   - Vault::{put, use_part, delete, counters}; part 2's ops are `impl Vault` in `user` and
//!     `reveal`
//!   - is_vault_label: the payloads keystored's device-sign op must refuse
//!   - VaultError::status: the wire status of a refusal
//!
//! INVARIANTS:
//!   - `use` leaves only to a sender the kernel attributed (not 0), that policyd allows
//!     `vault.use`, and that the item's own `readers` name — all three before the part is
//!     opened. An id that does not exist is NOT_FOUND to a sender policyd allows, DENY to any
//!     other (policyd is therefore asked before the record is read).
//!   - `reveal` leaves by one function, `Vault::reveal`, for a reveal grant of the item's own
//!     user (see `reveal`); `put` seals it and never opens it.
//!   - The owner service is the sender of the put, never a request field; only it deletes.
//!   - A nonce is 24 fresh random bytes per part; without entropy nothing is sealed and
//!     nothing is written, the id counter included.
//!   - An id is never given twice: the counter is written before the record, and the next id
//!     is above both the counter and every id on the shelf.
//!   - NO cache of records, ids, credentials or the device's key: keystored may start before
//!     its disk is mounted (a list read then would be wrong for good), and the device key may
//!     arrive or be reloaded later. Every call reads the shelf and derives the key anew. What
//!     the vault does hold in memory is what must not outlive a start: the grants (a reveal
//!     grant with its user's vault key, 30 seconds at most) and the ends of the waits.
//!   - No error value, counter or `Debug` output carries a label, a name or a byte of a part.
//!
//! THE DEVICE-SIGN ORACLE: the vault's key is derived from the device key's signature over
//! `seal::KEY_LABEL`. keystored's `OP_DEVICE_SIGN` signs any payload for a holder of
//! `crypto.sign`, so it would hand out exactly that key material. The op must refuse every
//! payload `is_vault_label` names, for every sender, whatever it holds.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::vec::Vec;

use nexus_wire::vault as wire;
use zeroize::Zeroizing;

pub mod attempts;
pub mod credential;
pub mod grant;
pub mod kdf;
pub mod places;
pub mod record;
pub mod reveal;
pub mod seal;
pub mod user;

pub use user::{Line, ProofHost};

use record::{Header, Record};
use seal::{Opened, Part, Place, Sealed, VaultKey, NONCE_LEN};

/// A put's request: the wire's own type (no `Debug`; the fields borrow the frame).
pub use nexus_wire::vault::ItemPut as PutRequest;

/// policyd capability for `put` and `delete`.
pub const CAP_STORE: &str = "vault.store";
/// policyd capability for `use_part` (the item's `readers` must name the sender as well).
pub const CAP_USE: &str = "vault.use";

/// Most items the vault holds.
pub const MAX_ITEMS: usize = 256;
/// Most items of one owner service.
pub const MAX_ITEMS_PER_OWNER: usize = 64;

/// Every payload that starts with this is the vault's and is never signed for anybody.
pub const LABEL_PREFIX: &[u8] = b"keystored.vault.";

// The core, the wire and keystored's own protocol are one contract.
const _: () = {
    use crate::protocol as ks;
    assert!(wire::MAGIC0 == ks::MAGIC0 && wire::MAGIC1 == ks::MAGIC1);
    assert!(wire::VERSION == ks::VERSION);
    assert!(wire::STATUS_OK == ks::STATUS_OK && wire::STATUS_NOT_FOUND == ks::STATUS_NOT_FOUND);
    assert!(wire::STATUS_MALFORMED == ks::STATUS_MALFORMED);
    assert!(wire::STATUS_TOO_LARGE == ks::STATUS_TOO_LARGE);
    assert!(wire::STATUS_UNSUPPORTED == ks::STATUS_UNSUPPORTED);
    assert!(wire::STATUS_DENY == ks::STATUS_DENY);
    // The new statuses and ops are free numbers on keystored's wire.
    assert!(
        wire::STATUS_FULL < ks::STATUS_KEY_EXISTS
            && wire::STATUS_UNAVAILABLE < ks::STATUS_KEY_EXISTS
    );
    assert!(wire::OP_ITEM_PUT > ks::OP_DEVICE_RELOAD);
    // What a put may carry is what a record may hold and an answer may return.
    assert!(wire::MAX_USE_LEN == 128 && wire::MAX_REVEAL_LEN == 256);
    assert!(wire::MAX_LABEL_LEN == 64 && wire::MAX_READERS == 2);
    assert!(wire::MAX_REVEAL_LEN <= u16::MAX as usize);
    assert!(wire::MAX_VALUE_LEN > wire::MAX_USE_LEN);
    assert!(MAX_ITEMS == 256 && MAX_ITEMS_PER_OWNER == 64 && MAX_ITEMS_PER_OWNER <= MAX_ITEMS);
    assert!(seal::KEY_LABEL.len() > LABEL_PREFIX.len());
};

/// True for a payload the device-sign op must refuse for everybody: anything that starts with
/// `keystored.vault.` — the vault's key label and every later one.
#[must_use]
pub fn is_vault_label(payload: &[u8]) -> bool {
    payload.starts_with(LABEL_PREFIX)
}

/// What the vault needs from the system around it.
pub trait Host {
    /// Fills `out` with fresh random bytes; false = no entropy (then `out` is not used).
    fn random(&mut self, out: &mut [u8]) -> bool;
    /// The device key's signature over `label`; `None` without a device key.
    fn device_signature(&mut self, label: &[u8]) -> Option<[u8; 64]>;
    /// policyd's answer for the kernel-attributed `sender` and `cap` (deny by default).
    fn allows(&mut self, sender: u64, cap: &str) -> bool;
}

/// Where a write landed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kept {
    /// On the disk: it survives a restart.
    Disk,
    /// In memory: it lives until the next start.
    ThisStart,
}

/// The shelf failed. Carries nothing: what failed is the shelf's own line to print.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ShelfError;

/// The records by id, and the id counter. A record is opaque bytes of at most
/// `record::MAX_RECORD_LEN`; the shelf wraps it in keystored's Integrity envelope.
pub trait Shelf {
    /// The record under `id`; `Ok(None)` if there is none.
    fn read(&mut self, id: u32) -> Result<Option<Vec<u8>>, ShelfError>;
    /// Stores `record` under `id` and says where it landed.
    fn write(&mut self, id: u32, record: &[u8]) -> Result<Kept, ShelfError>;
    /// Removes the record under `id`.
    fn remove(&mut self, id: u32) -> Result<(), ShelfError>;
    /// Every id that has a record, read now (never from a list kept since the start).
    fn ids(&mut self) -> Result<Vec<u32>, ShelfError>;
    /// The id counter; 0 = never written.
    fn next(&mut self) -> Result<u32, ShelfError>;
    /// Writes the id counter and says where it landed.
    fn set_next(&mut self, next: u32) -> Result<Kept, ShelfError>;
}

/// A refusal. It says which class, never what or whose; the one number two of them carry is
/// a wait in seconds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[must_use]
pub enum VaultError {
    /// The password does not open the credential; the attempt was counted.
    Wrong {
        /// Seconds until the next attempt is taken (0 while attempts are free).
        wait_s: u32,
    },
    /// The attempt was not taken: too many wrong ones, the wait is not over.
    Wait {
        /// Seconds until the next attempt is taken.
        wait_s: u32,
    },
    /// There was a credential and no copy of it is one, or a part under it does not open.
    Damaged,
    /// No item under this id (or it has no such part, or it does not open).
    NotFound,
    /// The request is not one.
    Malformed,
    /// A field is longer than its bound.
    TooLarge,
    /// The sender may not do this.
    Deny,
    /// 256 items, or 64 of this owner, or the ids are used up.
    Full,
    /// No entropy, no device key, or the shelf failed; nothing was sealed or written.
    Unavailable,
}

impl VaultError {
    /// The wire status of this refusal.
    #[must_use]
    pub const fn status(self) -> u8 {
        match self {
            Self::Wrong { .. } => wire::STATUS_WRONG,
            Self::Wait { .. } => wire::STATUS_WAIT,
            Self::Damaged => wire::STATUS_DAMAGED,
            Self::NotFound => wire::STATUS_NOT_FOUND,
            Self::Malformed => wire::STATUS_MALFORMED,
            Self::TooLarge => wire::STATUS_TOO_LARGE,
            Self::Deny => wire::STATUS_DENY,
            Self::Full => wire::STATUS_FULL,
            Self::Unavailable => wire::STATUS_UNAVAILABLE,
        }
    }
}

impl From<ShelfError> for VaultError {
    fn from(_: ShelfError) -> Self {
        Self::Unavailable
    }
}

/// A stored item's id and where it landed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stored {
    /// The new item's id; never given again.
    pub id: u32,
    /// `Disk` only if the id counter AND the record are on the disk.
    pub kept: Kept,
}

impl Stored {
    /// The answer's `persisted` byte.
    #[must_use]
    pub fn persisted(&self) -> bool {
        self.kept == Kept::Disk
    }
}

/// An item's use part, opened for a reader. No `Debug`; wiped on drop.
pub struct UsePart {
    kind: u8,
    part: Opened,
}

impl UsePart {
    /// The item's kind.
    #[must_use]
    pub fn kind(&self) -> u8 {
        self.kind
    }

    /// The part's bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.part.as_bytes()
    }
}

/// Counts for the stats line; wrapping. Numbers only.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Counters {
    /// Use parts handed out.
    pub used: u32,
    /// Requests answered DENY (put, use and delete together).
    pub refused: u32,
    /// Records met that did not decode or whose part did not open (the item is absent).
    pub unreadable: u32,
    /// Reveal parts handed out.
    pub revealed: u32,
    /// Proofs with a wrong password.
    pub wrong: u32,
}

/// The vault: its operations and their counters. It holds no record, no id and no key of the
/// device; of part 2 it holds the grants and the waits' ends, which end with the start.
#[derive(Default)]
pub struct Vault {
    counters: Counters,
    grants: grant::Grants,
    waits: attempts::Waits,
    /// `Line::Damaged` is said once per start.
    damaged_said: bool,
}

impl Vault {
    /// A vault with its counters at zero and no grant.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            counters: Counters { used: 0, refused: 0, unreadable: 0, revealed: 0, wrong: 0 },
            grants: grant::Grants::new(),
            waits: attempts::Waits::new(),
            damaged_said: false,
        }
    }

    /// The counters so far.
    #[must_use]
    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// Stores an item for `sender` (the kernel's id of who asks; it becomes the owner
    /// service). `active_user` is the session's user from sessiond's watch (empty = nobody),
    /// never a request field. Needs `vault.store`.
    pub fn put(
        &mut self,
        host: &mut dyn Host,
        shelf: &mut dyn Shelf,
        sender: u64,
        active_user: &[u8],
        req: &PutRequest<'_>,
    ) -> Result<Stored, VaultError> {
        let out = put(host, shelf, sender, active_user, req);
        self.count(out.as_ref().err());
        out
    }

    /// Opens the use part of item `id` for `sender`. Needs `vault.use` and the item's
    /// `readers` naming the sender.
    pub fn use_part(
        &mut self,
        host: &mut dyn Host,
        shelf: &mut dyn Shelf,
        sender: u64,
        id: u32,
    ) -> Result<UsePart, VaultError> {
        let out = use_part(host, shelf, sender, id, &mut self.counters);
        match &out {
            Ok(_) => self.counters.used = self.counters.used.wrapping_add(1),
            Err(err) => self.count(Some(err)),
        }
        out
    }

    /// Deletes item `id`. Needs `vault.store` and `sender` being the item's owner service.
    pub fn delete(
        &mut self,
        host: &mut dyn Host,
        shelf: &mut dyn Shelf,
        sender: u64,
        id: u32,
    ) -> Result<(), VaultError> {
        let out = delete(host, shelf, sender, id, &mut self.counters);
        self.count(out.as_ref().err());
        out
    }

    fn count(&mut self, err: Option<&VaultError>) {
        match err {
            Some(VaultError::Deny) => {
                self.counters.refused = self.counters.refused.wrapping_add(1);
            }
            Some(VaultError::Wrong { .. }) => {
                self.counters.wrong = self.counters.wrong.wrapping_add(1);
            }
            _ => {}
        }
    }
}

/// The first gate of every op: a sender the kernel attributed, and policyd's yes.
fn admit(host: &mut dyn Host, sender: u64, cap: &str) -> Result<(), VaultError> {
    if sender == 0 || !host.allows(sender, cap) {
        return Err(VaultError::Deny);
    }
    Ok(())
}

fn key(host: &mut dyn Host) -> Result<VaultKey, VaultError> {
    let signature = host.device_signature(seal::KEY_LABEL).ok_or(VaultError::Unavailable)?;
    let signature = Zeroizing::new(signature);
    VaultKey::from_device_signature(&signature).ok_or(VaultError::Unavailable)
}

/// 24 fresh random bytes, or the refusal. All-zero is what a source that did not fill looks
/// like; a real one gives it with probability 2^-192.
fn nonce(host: &mut dyn Host) -> Result<[u8; NONCE_LEN], VaultError> {
    let mut out = [0u8; NONCE_LEN];
    if !host.random(&mut out) || out == [0u8; NONCE_LEN] {
        return Err(VaultError::Unavailable);
    }
    Ok(out)
}

fn check(req: &PutRequest<'_>, active_user: &[u8]) -> Result<(), VaultError> {
    if req.kind == 0 || req.label.is_empty() || (req.use_part.is_empty() && req.reveal.is_empty()) {
        return Err(VaultError::Malformed);
    }
    if req.label.len() > wire::MAX_LABEL_LEN
        || req.use_part.len() > wire::MAX_USE_LEN
        || req.reveal.len() > wire::MAX_REVEAL_LEN
    {
        return Err(VaultError::TooLarge);
    }
    // Not the sender's field: a name the session cannot have means the caller is wrong.
    if active_user.len() > record::MAX_OWNER_USER_LEN {
        return Err(VaultError::Unavailable);
    }
    Ok(())
}

/// The next id: above the counter and above every id on the shelf, never 0. `None` when the
/// ids are used up (`u32::MAX` is never an id: the counter after it could not be written).
fn next_id(ids: &[u32], counter: u32) -> Option<u32> {
    let above_shelf = match ids.iter().max() {
        Some(max) => max.checked_add(1)?,
        None => 1,
    };
    let id = counter.max(above_shelf).max(1);
    (id != u32::MAX).then_some(id)
}

fn room(shelf: &mut dyn Shelf, ids: &[u32], owner: u64) -> Result<(), VaultError> {
    if ids.len() >= MAX_ITEMS {
        return Err(VaultError::Full);
    }
    // Fewer items than one owner's bound: no owner can have reached it; no record is read.
    if ids.len() < MAX_ITEMS_PER_OWNER {
        return Ok(());
    }
    let mut owned = 0usize;
    for id in ids {
        let Some(bytes) = shelf.read(*id)? else { continue };
        if record::decode(&bytes).is_some_and(|rec| rec.header.owner_service == owner) {
            owned += 1;
        }
    }
    if owned >= MAX_ITEMS_PER_OWNER {
        return Err(VaultError::Full);
    }
    Ok(())
}

fn put(
    host: &mut dyn Host,
    shelf: &mut dyn Shelf,
    sender: u64,
    active_user: &[u8],
    req: &PutRequest<'_>,
) -> Result<Stored, VaultError> {
    admit(host, sender, CAP_STORE)?;
    check(req, active_user)?;
    let ids = shelf.ids()?;
    room(shelf, &ids, sender)?;
    let id = next_id(&ids, shelf.next()?).ok_or(VaultError::Full)?;
    let after = id.checked_add(1).ok_or(VaultError::Full)?;

    // Everything that can fail without a write comes first: the key, then one nonce per part.
    let key = key(host)?;
    let reveal_nonce = if req.reveal.is_empty() { None } else { Some(nonce(host)?) };
    let use_nonce = if req.use_part.is_empty() { None } else { Some(nonce(host)?) };
    if reveal_nonce.is_some() && reveal_nonce == use_nonce {
        // One key, one nonce, two parts: a source that repeats is no entropy.
        return Err(VaultError::Unavailable);
    }

    let place = Place { id, owner_service: sender, kind: req.kind };
    let header = Header {
        kind: req.kind,
        owner_service: sender,
        owner_user: active_user,
        readers: req.readers,
        label: req.label,
    };
    let mut header_bytes = Vec::new();
    record::encode_header(&header, &mut header_bytes).ok_or(VaultError::Malformed)?;

    // Reveal first: the use part's seal covers the stored reveal part.
    let sealed_reveal: Option<Sealed> = match &reveal_nonce {
        Some(nonce) => {
            let context = record::reveal_context(&header_bytes);
            let sealed = seal::seal(&key, Part::Reveal, &place, &context, nonce, req.reveal);
            Some(sealed.ok_or(VaultError::Unavailable)?)
        }
        None => None,
    };
    let mut reveal_bytes = Vec::new();
    record::encode_part(sealed_reveal.as_ref(), wire::MAX_REVEAL_LEN, &mut reveal_bytes)
        .ok_or(VaultError::Malformed)?;
    let sealed_use: Option<Sealed> = match &use_nonce {
        Some(nonce) => {
            let context = record::use_context(&header_bytes, &reveal_bytes);
            let sealed = seal::seal(&key, Part::Use, &place, &context, nonce, req.use_part);
            Some(sealed.ok_or(VaultError::Unavailable)?)
        }
        None => None,
    };
    let mut bytes = header_bytes;
    record::encode_part(sealed_use.as_ref(), wire::MAX_USE_LEN, &mut bytes)
        .ok_or(VaultError::Malformed)?;
    bytes.extend_from_slice(&reveal_bytes);

    // The counter before the record: a cut between the two wastes an id, never repeats one.
    let counter_kept = shelf.set_next(after)?;
    let record_kept = shelf.write(id, &bytes)?;
    let kept = if counter_kept == Kept::Disk && record_kept == Kept::Disk {
        Kept::Disk
    } else {
        Kept::ThisStart
    };
    Ok(Stored { id, kept })
}

fn unreadable(counters: &mut Counters) -> VaultError {
    counters.unreadable = counters.unreadable.wrapping_add(1);
    VaultError::NotFound
}

fn use_part(
    host: &mut dyn Host,
    shelf: &mut dyn Shelf,
    sender: u64,
    id: u32,
    counters: &mut Counters,
) -> Result<UsePart, VaultError> {
    // 1 and 2: attributed by the kernel, allowed by policyd — before the shelf is touched.
    admit(host, sender, CAP_USE)?;
    let bytes = shelf.read(id)?.ok_or(VaultError::NotFound)?;
    let Some(rec): Option<Record<'_>> = record::decode(&bytes) else {
        return Err(unreadable(counters));
    };
    // 3: named by the item itself — before the key exists and the part is opened.
    if !rec.header.readers.names(sender) {
        return Err(VaultError::Deny);
    }
    let Some(stored) = rec.use_part else {
        return Err(VaultError::NotFound);
    };
    let key = key(host)?;
    let place = Place { id, owner_service: rec.header.owner_service, kind: rec.header.kind };
    match seal::open_use(&key, &place, &rec.use_context(), &stored) {
        Some(part) => Ok(UsePart { kind: rec.header.kind, part }),
        None => Err(unreadable(counters)),
    }
}

fn delete(
    host: &mut dyn Host,
    shelf: &mut dyn Shelf,
    sender: u64,
    id: u32,
    counters: &mut Counters,
) -> Result<(), VaultError> {
    admit(host, sender, CAP_STORE)?;
    let bytes = shelf.read(id)?.ok_or(VaultError::NotFound)?;
    // A record that does not decode names no owner: nobody deletes it through this op.
    let Some(rec) = record::decode(&bytes) else {
        return Err(unreadable(counters));
    };
    if rec.header.owner_service != sender {
        return Err(VaultError::Deny);
    }
    shelf.remove(id)?;
    Ok(())
}
