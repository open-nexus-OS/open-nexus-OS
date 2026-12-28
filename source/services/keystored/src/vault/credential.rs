// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The login password's stored form (RFC-0138 part 2): the wrap of a user's vault key
//!   in two copies, the attempts beside it, and the rule that reads them — pure, over a trait
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable at rest (record version 1; the labels and the associated text decide
//!   whether a stored credential opens)
//! TEST_COVERAGE: unit tests below (roundtrip, every truncation and flipped byte, the copies'
//!   rule); tests/vault_user_contract.rs through the vault
//!
//! PUBLIC API:
//!   - UserId: SHA-256 of a user's name — the folder of his records, a grant's binding
//!   - UserShelf / Slot / Found: the two copies and the attempts in the state store; Stores:
//!     that and the item shelf as the one store they are
//!   - Credential / Fresh: the 100-byte record; `wrap` makes one, `open` gives the vault key or
//!     nothing
//!   - DeviceSecret: `D`, what binds a credential to this device
//!   - judge: both copies -> none, damaged, or the copy that wins and the one to write anew
//!   - encode_tries / decode_tries: the attempts' record
//!
//! LAYOUT (little-endian, 100 bytes): `ver:u8 = 1 | gen:u32 | kdf:u8 = 1 (Argon2id 1.3) |
//!   m_kib:u32 | t:u8 | p:u8 = 1 | salt[16] | nonce[24] | wrapped[32] | tag[16]`
//!   XChaCha20-Poly1305 under `KEK = HKDF-SHA256(salt, stretched ‖ D, "keystored.vault.v1.user-kek")`;
//!   associated text `"NXC1" | user_len:u8 | user | the record's first 28 bytes`.
//!   The attempts: `ver:u8 = 1 | failed:u8`.
//!
//! INVARIANTS:
//!   - There is no hash of the password: the right one opens the wrap, a wrong one fails the tag.
//!   - `decode` is total and refuses every parameter below the floor or above the cap: such
//!     bytes are no credential (`kdf::Params` cannot hold them).
//!   - A credential opens only for the user it was made for, on the device it was made on, with
//!     the generation and parameters it was written with (all in the associated text or `KEK`).
//!   - `Found::Absent` is the mounted store's NOT_FOUND and nothing else; a store that failed
//!     or has not answered is an error, never an absence.
//!   - Stretched key, `D`, `KEK` material and the vault key are wiped on drop; no type that
//!     holds one has `Debug`. `UserId` has none either: it stands for a person.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::vec::Vec;

use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use nexus_wire::codec::Reader;
use nexus_wire::vault::user::MAX_USER_LEN;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::kdf::{Params, KEY_LEN, SALT_LEN};
use super::seal::{NONCE_LEN, TAG_LEN};
use super::ShelfError;

/// What the device key signs to give `D`. `super::is_vault_label` names it: signed for nobody.
pub const USER_LABEL: &[u8] = b"keystored.vault.v1.user";
/// HKDF info of the key that wraps a user's vault key.
pub const KEK_INFO: &[u8] = b"keystored.vault.v1.user-kek";
/// The record version this code writes and reads.
pub const RECORD_VERSION: u8 = 1;
/// The only key derivation a record names: Argon2id 1.3.
pub const KDF_ARGON2ID: u8 = 1;
/// Length of a user's vault key.
pub const USER_KEY_LEN: usize = 32;
/// Length of a credential record.
pub const RECORD_LEN: usize = HEAD_LEN + NONCE_LEN + USER_KEY_LEN + TAG_LEN;
/// Length of the attempts' record.
pub const TRIES_LEN: usize = 2;

/// What the associated text covers of the record itself: everything before the nonce.
const HEAD_LEN: usize = 1 + 4 + 1 + 4 + 1 + 1 + SALT_LEN;
const AAD_MAGIC: &[u8; 4] = b"NXC1";

const _: () = assert!(RECORD_LEN == 100 && HEAD_LEN == 28);

/// A user, as the vault keys his records and binds his grants: SHA-256 of the name. No `Debug`.
#[derive(Clone, Copy)]
pub struct UserId([u8; 32]);

impl UserId {
    /// The id of the user with this name.
    #[must_use]
    pub fn of(user: &[u8]) -> Self {
        Self(Sha256::digest(user).into())
    }

    /// The whole digest (a grant's binding; compare it in constant time).
    #[must_use]
    pub fn digest(&self) -> &[u8; 32] {
        &self.0
    }

    /// The first 16 bytes: the folder's name is their 32 hex digits.
    #[must_use]
    pub fn folder(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out.copy_from_slice(&self.0[..16]);
        out
    }
}

/// One of a user's records.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Slot {
    /// The credential's first copy, written first.
    CredA,
    /// The credential's second copy.
    CredB,
    /// The attempts.
    Tries,
}

/// What the store holds in a slot.
pub enum Found {
    /// The mounted store said that there is none.
    Absent,
    /// The record's bytes (untrusted: they come from the disk).
    Bytes(Vec<u8>),
    /// Something lies there and is not what was written, or the store says it lost it.
    Unreadable,
}

/// A user's records in the state store. Nothing of it lives in memory: an error is an error.
///
/// One rule binds an implementation: from the moment the item side of the same store
/// ([`super::Shelf`]) can no longer ask the disk for every item, every `slot` here fails. The
/// vault relies on it when it concludes "no password" (it asks the copies again after it
/// looked at the items).
pub trait UserShelf {
    /// What lies in `slot`. `Err` for a store that failed or has not answered.
    fn slot(&mut self, user: &UserId, slot: Slot) -> Result<Found, ShelfError>;
    /// Writes `slot` (an unreadable record in its place is replaced).
    fn set_slot(&mut self, user: &UserId, slot: Slot, bytes: &[u8]) -> Result<(), ShelfError>;
    /// Deletes `slot`; deleting what is not there is no error.
    fn clear_slot(&mut self, user: &UserId, slot: Slot) -> Result<(), ShelfError>;
    /// Puts every record into both regions of the disk (RFC-0139). `Ok` only if the store did.
    fn checkpoint(&mut self) -> Result<(), ShelfError>;
}

/// The one store the password's operations work on: the items and the users' records.
pub trait Stores: super::Shelf + UserShelf {}

impl<T: super::Shelf + UserShelf> Stores for T {}

/// `D`: 32 bytes derived from the device key's signature over [`USER_LABEL`]. No `Debug`.
pub struct DeviceSecret(Zeroizing<[u8; 32]>);

impl DeviceSecret {
    /// Derives `D`; the signature is never `D` itself.
    #[must_use]
    pub fn from_device_signature(signature: &[u8; 64]) -> Option<Self> {
        let hk = Hkdf::<Sha256>::new(Some(USER_LABEL), signature);
        let mut out = Zeroizing::new([0u8; 32]);
        hk.expand(USER_LABEL, out.as_mut_slice()).ok()?;
        Some(Self(out))
    }
}

/// A user's vault key `UK`. No `Debug`; wiped on drop.
pub struct UserKey(Zeroizing<[u8; USER_KEY_LEN]>);

impl UserKey {
    /// The key of these bytes (32 fresh random ones, or an opened wrap).
    #[must_use]
    pub fn new(bytes: Zeroizing<[u8; USER_KEY_LEN]>) -> Self {
        Self(bytes)
    }

    /// The key's bytes, for the seal-3 key's derivation.
    #[must_use]
    pub fn bytes(&self) -> &[u8; USER_KEY_LEN] {
        &self.0
    }

    /// A second holder of the same key (a reveal grant holds one until its use or end).
    #[must_use]
    pub fn share(&self) -> Self {
        Self(Zeroizing::new(*self.0))
    }
}

/// A credential record. It holds no secret: the wrap is ciphertext.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Credential {
    gen: u32,
    params: Params,
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
    wrapped: [u8; USER_KEY_LEN],
    tag: [u8; TAG_LEN],
}

fn kek(
    stretched: &[u8; KEY_LEN],
    device: &DeviceSecret,
    salt: &[u8; SALT_LEN],
) -> Option<XChaCha20Poly1305> {
    let mut material = Zeroizing::new([0u8; KEY_LEN + 32]);
    material[..KEY_LEN].copy_from_slice(stretched);
    material[KEY_LEN..].copy_from_slice(device.0.as_slice());
    let hk = Hkdf::<Sha256>::new(Some(salt), material.as_slice());
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(KEK_INFO, okm.as_mut_slice()).ok()?;
    let key: &[u8; 32] = &okm;
    Some(XChaCha20Poly1305::new(key.into()))
}

fn aad(user: &[u8], head: &[u8; HEAD_LEN]) -> Option<Vec<u8>> {
    if user.is_empty() || user.len() > MAX_USER_LEN {
        return None;
    }
    let mut out = Vec::with_capacity(AAD_MAGIC.len() + 1 + user.len() + HEAD_LEN);
    out.extend_from_slice(AAD_MAGIC);
    out.push(user.len() as u8);
    out.extend_from_slice(user);
    out.extend_from_slice(head);
    Some(out)
}

/// The clear fields of a credential that is about to be made.
#[derive(Clone, Copy)]
pub struct Fresh {
    /// 1 for a first password, the old record's `gen + 1` for a changed one.
    pub gen: u32,
    /// The parameters the password was stretched with.
    pub params: Params,
    /// The salt the password was stretched with: 16 fresh random bytes.
    pub salt: [u8; SALT_LEN],
    /// The wrap's nonce: 24 fresh random bytes.
    pub nonce: [u8; NONCE_LEN],
}

impl Credential {
    /// Wraps `user_key` for `user` under the stretched password and `D`.
    #[must_use]
    pub fn wrap(
        user: &[u8],
        fresh: &Fresh,
        stretched: &[u8; KEY_LEN],
        device: &DeviceSecret,
        user_key: &UserKey,
    ) -> Option<Self> {
        let mut out = Self {
            gen: fresh.gen,
            params: fresh.params,
            salt: fresh.salt,
            nonce: fresh.nonce,
            wrapped: [0; USER_KEY_LEN],
            tag: [0; TAG_LEN],
        };
        let aad = aad(user, &out.head())?;
        let mut buf = Zeroizing::new(*user_key.bytes());
        let tag = kek(stretched, device, &fresh.salt)?
            .encrypt_inout_detached(&XNonce::from(fresh.nonce), &aad, buf.as_mut_slice().into())
            .ok()?;
        out.wrapped = *buf;
        out.tag = tag.into();
        Some(out)
    }

    /// The vault key, if `stretched` comes from the right password for `user` on this device.
    #[must_use]
    pub fn open(
        &self,
        user: &[u8],
        stretched: &[u8; KEY_LEN],
        device: &DeviceSecret,
    ) -> Option<UserKey> {
        let aad = aad(user, &self.head())?;
        let mut buf = Zeroizing::new(self.wrapped);
        kek(stretched, device, &self.salt)?
            .decrypt_inout_detached(
                &XNonce::from(self.nonce),
                &aad,
                buf.as_mut_slice().into(),
                &Tag::from(self.tag),
            )
            .ok()?;
        Some(UserKey(buf))
    }

    /// How often the password was set; the higher of two copies wins.
    #[must_use]
    pub fn gen(&self) -> u32 {
        self.gen
    }

    /// The parameters the password was stretched with.
    #[must_use]
    pub fn params(&self) -> Params {
        self.params
    }

    /// The salt the password was stretched with.
    #[must_use]
    pub fn salt(&self) -> &[u8; SALT_LEN] {
        &self.salt
    }

    fn head(&self) -> [u8; HEAD_LEN] {
        let mut out = [0u8; HEAD_LEN];
        out[0] = RECORD_VERSION;
        out[1..5].copy_from_slice(&self.gen.to_le_bytes());
        out[5] = KDF_ARGON2ID;
        out[6..10].copy_from_slice(&self.params.m_kib().to_le_bytes());
        out[10] = self.params.t();
        out[11] = 1;
        out[12..].copy_from_slice(&self.salt);
        out
    }

    /// The record's 100 bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; RECORD_LEN] {
        let mut out = [0u8; RECORD_LEN];
        let (head, rest) = out.split_at_mut(HEAD_LEN);
        head.copy_from_slice(&self.head());
        let (nonce, rest) = rest.split_at_mut(NONCE_LEN);
        nonce.copy_from_slice(&self.nonce);
        let (wrapped, tag) = rest.split_at_mut(USER_KEY_LEN);
        wrapped.copy_from_slice(&self.wrapped);
        tag.copy_from_slice(&self.tag);
        out
    }

    /// Decodes stored bytes. Total: `None` for anything that is not exactly one version-1
    /// record with Argon2id, one lane and parameters inside floor and cap.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        r.expect_u8(RECORD_VERSION)?;
        let gen = r.take_u32le()?;
        r.expect_u8(KDF_ARGON2ID)?;
        let m_kib = r.take_u32le()?;
        let t = r.take_u8()?;
        r.expect_u8(1)?;
        let params = Params::new(m_kib, t)?;
        let salt = r.take_bytes(SALT_LEN)?.try_into().ok()?;
        let nonce = r.take_bytes(NONCE_LEN)?.try_into().ok()?;
        let wrapped = r.take_bytes(USER_KEY_LEN)?.try_into().ok()?;
        let tag = r.take_bytes(TAG_LEN)?.try_into().ok()?;
        r.finish_exact()?;
        Some(Self { gen, params, salt, nonce, wrapped, tag })
    }
}

/// One copy as it was read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Copy {
    /// The store said that there is none.
    Absent,
    /// A record that decodes.
    Good(Credential),
    /// Something is there and is no credential.
    Bad,
}

impl Copy {
    /// What the store's answer for a copy's slot is.
    #[must_use]
    pub fn of(found: &Found) -> Self {
        match found {
            Found::Absent => Self::Absent,
            Found::Bytes(bytes) => Credential::decode(bytes).map_or(Self::Bad, Self::Good),
            Found::Unreadable => Self::Bad,
        }
    }
}

/// What two copies say together.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Judged {
    /// Neither is there. Whether that means "no password" is the caller's to settle.
    Absent,
    /// Something is there and no copy is a credential.
    Damaged,
    /// A credential: the copy that wins, and the slot to write it into anew, if any.
    Set {
        /// The winning copy.
        credential: Credential,
        /// The other copy's slot, when it is absent, bad, older or different.
        heal: Option<Slot>,
    },
}

/// The copies' rule: both good — the higher `gen` wins (`a` on a tie); one good — it wins; the
/// other copy is written anew unless it is the same bytes.
#[must_use]
pub fn judge(a: Copy, b: Copy) -> Judged {
    match (a, b) {
        (Copy::Absent, Copy::Absent) => Judged::Absent,
        (Copy::Good(a), Copy::Good(b)) if a == b => Judged::Set { credential: a, heal: None },
        (Copy::Good(a), Copy::Good(b)) if b.gen > a.gen => {
            Judged::Set { credential: b, heal: Some(Slot::CredA) }
        }
        (Copy::Good(a), _) => Judged::Set { credential: a, heal: Some(Slot::CredB) },
        (_, Copy::Good(b)) => Judged::Set { credential: b, heal: Some(Slot::CredA) },
        _ => Judged::Damaged,
    }
}

/// The attempts' record for `failed` wrong attempts in a row.
#[must_use]
pub fn encode_tries(failed: u8) -> [u8; TRIES_LEN] {
    [RECORD_VERSION, failed]
}

/// Decodes the attempts' record; `None` for anything else (the caller counts that as five).
#[must_use]
pub fn decode_tries(bytes: &[u8]) -> Option<u8> {
    match bytes {
        [RECORD_VERSION, failed] => Some(*failed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &[u8] = b"synthetic-user";
    const STRETCHED: [u8; KEY_LEN] = [0x31; KEY_LEN];

    fn device(byte: u8) -> DeviceSecret {
        DeviceSecret::from_device_signature(&[byte; 64]).unwrap()
    }

    fn credential(gen: u32) -> Credential {
        let key = UserKey::new(Zeroizing::new([0x77; USER_KEY_LEN]));
        let (salt, nonce) = ([gen as u8; SALT_LEN], [0x22; NONCE_LEN]);
        let fresh = Fresh { gen, params: Params::FLOOR, salt, nonce };
        Credential::wrap(USER, &fresh, &STRETCHED, &device(1), &key).unwrap()
    }

    #[test]
    fn a_credential_roundtrips_and_opens() {
        let cred = credential(7);
        let bytes = cred.encode();
        assert_eq!(bytes.len(), 100);
        assert_eq!(&bytes[..12], &[1, 7, 0, 0, 0, 1, 0x00, 0x4C, 0, 0, 2, 1]);
        assert!(Credential::decode(&bytes) == Some(cred));
        assert_ne!(cred.wrapped, [0x77; USER_KEY_LEN]);
        let opened = cred.open(USER, &STRETCHED, &device(1));
        assert!(opened.is_some_and(|key| key.bytes() == &[0x77; USER_KEY_LEN]));
    }

    #[test]
    fn test_reject_another_password_device_or_user() {
        let cred = credential(1);
        assert!(cred.open(USER, &[0x32; KEY_LEN], &device(1)).is_none());
        assert!(cred.open(USER, &STRETCHED, &device(2)).is_none());
        assert!(cred.open(b"synthetic-usex", &STRETCHED, &device(1)).is_none());
        assert!(cred.open(b"", &STRETCHED, &device(1)).is_none());
        assert!(cred.open(&[b'u'; MAX_USER_LEN + 1], &STRETCHED, &device(1)).is_none());
    }

    #[test]
    fn test_reject_every_truncation_and_every_flipped_byte() {
        let bytes = credential(3).encode();
        for len in 0..bytes.len() {
            assert!(Credential::decode(&bytes[..len]).is_none(), "{len}");
        }
        let mut long = bytes.to_vec();
        long.push(0);
        assert!(Credential::decode(&long).is_none());
        for i in 0..bytes.len() {
            for bit in [0x01, 0x80] {
                let mut changed = bytes;
                changed[i] ^= bit;
                // A changed byte is no record, or a record that does not open.
                let opens = Credential::decode(&changed)
                    .and_then(|cred| cred.open(USER, &STRETCHED, &device(1)));
                assert!(opens.is_none(), "byte {i} bit {bit:#x}");
            }
        }
    }

    #[test]
    fn test_reject_parameters_outside_floor_and_cap() {
        let put = |at: usize, with: &[u8]| {
            let mut bytes = credential(1).encode();
            bytes[at..at + with.len()].copy_from_slice(with);
            Credential::decode(&bytes).is_some()
        };
        assert!(put(6, &19_456u32.to_le_bytes()));
        assert!(!put(0, &[2]), "version");
        assert!(!put(5, &[2]), "kdf");
        assert!(!put(6, &19_455u32.to_le_bytes()), "m below the floor");
        assert!(!put(6, &8u32.to_le_bytes()), "m tiny");
        assert!(!put(6, &32_769u32.to_le_bytes()), "m above the cap");
        assert!(!put(10, &[1]), "t below the floor");
        assert!(!put(10, &[17]), "t above the cap");
        assert!(!put(11, &[2]), "p");
        assert!(!put(11, &[0]), "p");
    }

    #[test]
    fn the_copies_rule() {
        let (old, new) = (credential(4), credential(5));
        let set = |credential, heal| Judged::Set { credential, heal };
        assert!(judge(Copy::Absent, Copy::Absent) == Judged::Absent);
        assert!(judge(Copy::Good(new), Copy::Good(new)) == set(new, None));
        assert!(judge(Copy::Good(new), Copy::Good(old)) == set(new, Some(Slot::CredB)));
        assert!(judge(Copy::Good(old), Copy::Good(new)) == set(new, Some(Slot::CredA)));
        assert!(judge(Copy::Good(new), Copy::Absent) == set(new, Some(Slot::CredB)));
        assert!(judge(Copy::Good(new), Copy::Bad) == set(new, Some(Slot::CredB)));
        assert!(judge(Copy::Absent, Copy::Good(old)) == set(old, Some(Slot::CredA)));
        assert!(judge(Copy::Bad, Copy::Good(old)) == set(old, Some(Slot::CredA)));
        assert!(judge(Copy::Bad, Copy::Absent) == Judged::Damaged);
        assert!(judge(Copy::Absent, Copy::Bad) == Judged::Damaged);
        assert!(judge(Copy::Bad, Copy::Bad) == Judged::Damaged);
        // The same generation with other bytes: `a` wins and `b` is written anew.
        let mut twin = old;
        twin.nonce[0] ^= 1;
        assert!(judge(Copy::Good(old), Copy::Good(twin)) == set(old, Some(Slot::CredB)));
    }

    #[test]
    fn the_attempts_record() {
        assert_eq!(decode_tries(&encode_tries(0)), Some(0));
        assert_eq!(decode_tries(&encode_tries(200)), Some(200));
        for bytes in [&[][..], &[1], &[2, 0], &[1, 0, 0], &[0, 0]] {
            assert_eq!(decode_tries(bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn a_user_is_a_digest() {
        let id = UserId::of(USER);
        assert_eq!(&id.folder()[..], &id.digest()[..16]);
        assert_ne!(UserId::of(b"synthetic-usex").digest(), id.digest());
    }
}
