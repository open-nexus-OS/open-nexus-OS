// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What a user's login password opens (RFC-0138 part 2): an item's `reveal` part for
//!   a grant, the list of his items, and the move of his parts between seal 1 and seal 3
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; the wire is `nexus_wire::vault::user`)
//! TEST_COVERAGE: tests/vault_user_contract.rs (every reject of reveal and list, the move
//!   there and back, a record written half)
//!
//! PUBLIC API:
//!   - Vault::reveal: the reveal part of an item of the active user, for his reveal grant
//!   - Vault::list: the active user's items and those without an owner, 16 at a time
//!   - under_password: whether an item witnesses that a user has a password
//!   - move_parts: a user's reveal parts from one seal to the other
//!
//! INVARIANTS:
//!   - A reveal part leaves only for a grant that is this sender's, for reveal, whose user is
//!     the active user AND the item's owner. policyd is asked first, the grant is used up
//!     second — whether or not the item answers — and only then is a record read.
//!   - An item without an owner is listed and never shown. Another user's item is neither.
//!   - A move rewrites a record in ONE write: the reveal part under the other key, and — since
//!     the `use` part's seal covers the stored reveal part — the `use` part under the device
//!     key again, both with fresh nonces. Before and after that write the record opens; a cut
//!     in a row of moves leaves parts under both seals, and both open with what a proof gives.
//!   - A part that does not open is left as it lies and counted, never rewritten.
//!   - No type here has `Debug`: an entry carries a label, a part its bytes.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::vec::Vec;

use nexus_wire::vault as wire;
use nexus_wire::vault::user::{self as wire_user, Grant, Purpose};

use super::credential::{UserId, UserKey};
use super::record::{self, Record};
use super::seal::{self, Opened, Part, Place, VaultKey, SEAL_DEVICE_SOFTWARE, SEAL_USER_KEY};
use super::{admit, key, nonce, unreadable, Counters, Host, Kept, ProofHost, Shelf};
use super::{Vault, VaultError};

/// policyd capability for `reveal`.
pub const CAP_REVEAL: &str = "vault.reveal";
/// policyd capability for `list`.
pub const CAP_LIST: &str = "vault.list";

/// An item's reveal part, opened for a grant. No `Debug`; wiped on drop.
pub struct RevealPart {
    kind: u8,
    part: Opened,
}

impl RevealPart {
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

/// One listed item. No `Debug`: the label says what the item opens.
pub struct Entry {
    /// The item.
    pub id: u32,
    /// What it is.
    pub kind: u8,
    /// `wire_user::ENTRY_*`.
    pub flags: u8,
    /// What a person calls it.
    pub label: Vec<u8>,
}

/// One answer of `list`.
pub struct Listed {
    /// More items lie above the last entry's id.
    pub more: bool,
    /// At most `wire_user::LIST_MAX`, ids ascending.
    pub entries: Vec<Entry>,
}

/// Which seal a move leads to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum To {
    /// Seal 3: after a right proof.
    Password,
    /// Seal 1: before the password is removed.
    Device,
}

/// What a move did.
#[derive(Default)]
pub(super) struct Moved {
    /// Records rewritten onto the disk.
    pub moved: u32,
    /// Records rewritten that the disk did not take (they live for this start).
    pub off_disk: u32,
    /// Parts under the seal to leave that did not open.
    pub left: u32,
}

impl Vault {
    /// Opens the reveal part of item `id` for `sender`. Needs `vault.reveal` and a reveal grant
    /// this sender got for the active user, who must be the item's owner. The grant is used up.
    pub fn reveal(
        &mut self,
        host: &mut dyn ProofHost,
        shelf: &mut dyn Shelf,
        sender: u64,
        active_user: &[u8],
        id: u32,
        grant: &Grant,
    ) -> Result<RevealPart, VaultError> {
        let out = reveal(self, host, shelf, sender, active_user, id, grant);
        match &out {
            Ok(_) => self.counters.revealed = self.counters.revealed.wrapping_add(1),
            Err(err) => self.count(Some(err)),
        }
        out
    }

    /// The items of the active user and those without an owner, with ids above `after`. Needs
    /// `vault.list`. With nobody active: none.
    pub fn list(
        &mut self,
        host: &mut dyn Host,
        shelf: &mut dyn Shelf,
        sender: u64,
        active_user: &[u8],
        after: u32,
    ) -> Result<Listed, VaultError> {
        let out = list(host, shelf, sender, active_user, after);
        self.count(out.as_ref().err());
        out
    }
}

fn reveal(
    vault: &mut Vault,
    host: &mut dyn ProofHost,
    shelf: &mut dyn Shelf,
    sender: u64,
    active_user: &[u8],
    id: u32,
    grant: &Grant,
) -> Result<RevealPart, VaultError> {
    admit(host, sender, CAP_REVEAL)?;
    // Used up here, before any record is read. No grant is ever made for the empty name, so
    // with nobody active this ends the grant and gives nothing.
    let now_ns = host.now_ns();
    let who = UserId::of(active_user);
    let taken = vault.grants.take(grant, sender, &who, Purpose::Reveal, now_ns);
    let taken = taken.filter(|_| !active_user.is_empty()).ok_or(VaultError::Deny)?;
    let user_key = taken.key().ok_or(VaultError::Deny)?;

    let bytes = shelf.read(id)?.ok_or(VaultError::NotFound)?;
    let Some(rec): Option<Record<'_>> = record::decode(&bytes) else {
        return Err(unreadable(&mut vault.counters));
    };
    if rec.header.owner_user != active_user {
        return Err(VaultError::Deny);
    }
    let Some(stored) = rec.reveal else {
        return Err(VaultError::NotFound);
    };
    let opener = match stored.seal {
        SEAL_DEVICE_SOFTWARE => key(host)?,
        SEAL_USER_KEY => personal(user_key)?,
        _ => return Err(unreadable(&mut vault.counters)),
    };
    let place = Place { id, owner_service: rec.header.owner_service, kind: rec.header.kind };
    let context = record::reveal_context(rec.header_bytes);
    match seal::open_reveal(&opener, &place, &context, &stored) {
        Some(part) => Ok(RevealPart { kind: rec.header.kind, part }),
        None => Err(unreadable(&mut vault.counters)),
    }
}

fn list(
    host: &mut dyn Host,
    shelf: &mut dyn Shelf,
    sender: u64,
    active_user: &[u8],
    after: u32,
) -> Result<Listed, VaultError> {
    admit(host, sender, CAP_LIST)?;
    let mut listed = Listed { more: false, entries: Vec::new() };
    if active_user.is_empty() {
        return Ok(listed);
    }
    let mut ids = shelf.ids()?;
    ids.sort_unstable();
    for id in ids.into_iter().filter(|id| *id > after) {
        let Some(bytes) = shelf.read(id)? else { continue };
        let Some(rec) = record::decode(&bytes) else { continue };
        let owned = rec.header.owner_user == active_user;
        if !owned && !rec.header.owner_user.is_empty() {
            continue;
        }
        if listed.entries.len() == wire_user::LIST_MAX {
            listed.more = true;
            break;
        }
        let mut flags = 0;
        if rec.use_part.is_some() {
            flags |= wire_user::ENTRY_HAS_USE;
        }
        if let Some(part) = rec.reveal {
            flags |= wire_user::ENTRY_HAS_REVEAL;
            if part.seal == SEAL_USER_KEY {
                flags |= wire_user::ENTRY_UNDER_PASSWORD;
            }
        }
        if owned {
            flags |= wire_user::ENTRY_OWNED;
        }
        let label = rec.header.label.to_vec();
        listed.entries.push(Entry { id, kind: rec.header.kind, flags, label });
    }
    Ok(listed)
}

fn personal(user_key: &UserKey) -> Result<VaultKey, VaultError> {
    VaultKey::from_user_key(user_key.bytes()).ok_or(VaultError::Unavailable)
}

/// Whether an item of `user` has its reveal part under seal 3: the witness that he has a
/// password although no credential is to be found.
pub(super) fn under_password(shelf: &mut dyn Shelf, user: &[u8]) -> Result<bool, VaultError> {
    for id in shelf.ids()? {
        let Some(bytes) = shelf.read(id)? else { continue };
        let Some(rec) = record::decode(&bytes) else { continue };
        let sealed = rec.reveal.is_some_and(|part| part.seal == SEAL_USER_KEY);
        if sealed && rec.header.owner_user == user {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Moves every reveal part of `user` to the seal `to` names. An error is the shelf's or the
/// entropy's; what was moved before it stays moved (both seals open).
pub(super) fn move_parts(
    host: &mut dyn Host,
    shelf: &mut dyn Shelf,
    user: &[u8],
    user_key: &UserKey,
    to: To,
    counters: &mut Counters,
) -> Result<Moved, VaultError> {
    let device = key(host)?;
    let personal = personal(user_key)?;
    let (from, into) = match to {
        To::Password => (&device, &personal),
        To::Device => (&personal, &device),
    };
    let mut done = Moved::default();
    for id in shelf.ids()? {
        let Some(bytes) = shelf.read(id)? else { continue };
        let Some(rec) = record::decode(&bytes) else { continue };
        let lies_there = rec.reveal.is_some_and(|part| part.seal == from.seal_number());
        if !lies_there || rec.header.owner_user != user {
            continue;
        }
        let Some(rewritten) = reseal(host, id, &rec, from, into, &device)? else {
            let _ = unreadable(counters);
            done.left += 1;
            continue;
        };
        match shelf.write(id, &rewritten)? {
            Kept::Disk => done.moved += 1,
            Kept::ThisStart => done.off_disk += 1,
        }
    }
    Ok(done)
}

/// The record of item `id` with its reveal part under `into`; `None` if a part does not open.
fn reseal(
    host: &mut dyn Host,
    id: u32,
    rec: &Record<'_>,
    from: &VaultKey,
    into: &VaultKey,
    device: &VaultKey,
) -> Result<Option<Vec<u8>>, VaultError> {
    let place = Place { id, owner_service: rec.header.owner_service, kind: rec.header.kind };
    let reveal_context = record::reveal_context(rec.header_bytes);
    let Some(stored) = rec.reveal else { return Ok(None) };
    let Some(reveal) = seal::open_reveal(from, &place, &reveal_context, &stored) else {
        return Ok(None);
    };
    let used = match rec.use_part {
        Some(stored) => match seal::open_use(device, &place, &rec.use_context(), &stored) {
            Some(opened) => Some(opened),
            None => return Ok(None),
        },
        None => None,
    };

    // Everything that can fail comes before a byte of the new record: one nonce per part.
    let reveal_nonce = nonce(host)?;
    let use_nonce = if used.is_some() { Some(nonce(host)?) } else { None };
    if use_nonce == Some(reveal_nonce) {
        return Err(VaultError::Unavailable);
    }
    let plain = reveal.as_bytes();
    let sealed = seal::seal(into, Part::Reveal, &place, &reveal_context, &reveal_nonce, plain);
    let sealed = sealed.ok_or(VaultError::Unavailable)?;
    let mut reveal_bytes = Vec::new();
    record::encode_part(Some(&sealed), wire::MAX_REVEAL_LEN, &mut reveal_bytes)
        .ok_or(VaultError::Unavailable)?;

    let mut out = rec.header_bytes.to_vec();
    let sealed_use = match (&used, &use_nonce) {
        (Some(used), Some(use_nonce)) => {
            let context = record::use_context(rec.header_bytes, &reveal_bytes);
            let plain = used.as_bytes();
            let sealed = seal::seal(device, Part::Use, &place, &context, use_nonce, plain);
            Some(sealed.ok_or(VaultError::Unavailable)?)
        }
        _ => None,
    };
    record::encode_part(sealed_use.as_ref(), wire::MAX_USE_LEN, &mut out)
        .ok_or(VaultError::Unavailable)?;
    out.extend_from_slice(&reveal_bytes);
    Ok(Some(out))
}
