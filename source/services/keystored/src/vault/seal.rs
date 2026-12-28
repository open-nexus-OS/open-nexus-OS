// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The seal of one part of a vault item (RFC-0138): XChaCha20-Poly1305 under a key
//!   derived from the device key (seal 1) or from the user's vault key (seal 3), bound to the
//!   part's place
//! OWNERS: @runtime
//! STATUS: Functional (seal 1 "device, software root"; seal 3 "the user's password")
//! API_STABILITY: Stable at rest — the key labels, the AAD and the seal numbers decide whether a
//!   stored part opens; changing one loses every item
//! TEST_COVERAGE: unit tests below (place, part, context, seal number, tamper);
//!   tests/vault_contract.rs and tests/vault_user_contract.rs through the vault
//!
//! PUBLIC API:
//!   - KEY_LABEL: what the device key signs; the signature is the key's input material
//!   - VaultKey::from_device_signature: HKDF-SHA256(salt = label, ikm = signature, info = label)
//!   - VaultKey::from_user_key: the same shape over the user's vault key and `SEAL3_LABEL`
//!   - seal: one part under a caller-given random nonce, with the key's seal number
//!   - open_use / open_reveal: the two functions that open a part
//!   - context: SHA-256 over the record bytes a part is bound to
//!
//! INVARIANTS:
//!   - AAD = "NXV1" | part:u8 | id:u32le | owner_service:u64le | kind:u8 | context[32]: a part
//!     opens only as this part of this item of this owner and kind, inside the record bytes
//!     `context` covers (the clear header; for `use` also the stored reveal part).
//!   - The nonce is the caller's 24 random bytes; this module has no source of its own and
//!     never derives one.
//!   - A key opens only parts stored with its own seal number.
//!   - A failed open returns `None`; the buffer it worked in is wiped.
//!   - Key, key material and opened bytes are wiped on drop and have no `Debug`.
//!
//! WHAT SEAL 1 IS: the key comes from the device key, whose seed lies on the same disk. It
//! keeps a part out of a dump, a log, a report and a backup of the directory, and refuses a
//! changed or moved part. It does not keep it from whoever reads the whole disk.
//! WHAT SEAL 3 IS: the key comes from the user's vault key, which only the login password
//! unwraps. It holds against whoever reads the disk as far as the password is strong.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::vec::Vec;

use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// What the device key signs to give the vault's key material (HKDF salt and info as well).
/// keystored's device-sign op must refuse every payload `super::is_vault_label` names.
pub const KEY_LABEL: &[u8] = b"keystored.vault.v1.device";

/// Seal number of an absent part.
pub const SEAL_ABSENT: u8 = 0;
/// Seal number 1: the key is derived from the device key (software root).
pub const SEAL_DEVICE_SOFTWARE: u8 = 1;
/// Seal number 3: the key is derived from the user's vault key (RFC-0138 part 2).
pub const SEAL_USER_KEY: u8 = 3;
/// HKDF salt and info of the seal-3 key.
pub const SEAL3_LABEL: &[u8] = b"keystored.vault.v1.seal3";

/// Nonce length of XChaCha20-Poly1305.
pub const NONCE_LEN: usize = 24;
/// Tag length of Poly1305.
pub const TAG_LEN: usize = 16;
/// Length of a context digest.
pub const CONTEXT_LEN: usize = 32;

const AAD_MAGIC: &[u8; 4] = b"NXV1";
const AAD_LEN: usize = 4 + 1 + 4 + 8 + 1 + CONTEXT_LEN;

/// Which part of an item.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// What a reader service works with.
    Use = 1,
    /// What a person may see again.
    Reveal = 2,
}

/// Where a part belongs. `id` is the key the record is stored under, never a field of it.
#[derive(Clone, Copy)]
pub struct Place {
    /// The item's id.
    pub id: u32,
    /// The kernel's sender id of the service that stored the item.
    pub owner_service: u64,
    /// The item's kind.
    pub kind: u8,
}

/// A key of the vault and the seal number of what it seals. No `Debug`; the cipher wipes its
/// key on drop.
pub struct VaultKey {
    cipher: XChaCha20Poly1305,
    seal: u8,
}

impl VaultKey {
    /// Derives the seal-1 key from the device key's signature over [`KEY_LABEL`] (RFC 8032
    /// signing is deterministic, so every start derives the same key). The signature is never
    /// the key.
    #[must_use]
    pub fn from_device_signature(signature: &[u8; 64]) -> Option<Self> {
        Self::derive(KEY_LABEL, signature, SEAL_DEVICE_SOFTWARE)
    }

    /// Derives the seal-3 key from the user's vault key. The vault key is never the key.
    #[must_use]
    pub fn from_user_key(user_key: &[u8; 32]) -> Option<Self> {
        Self::derive(SEAL3_LABEL, user_key, SEAL_USER_KEY)
    }

    fn derive(label: &[u8], material: &[u8], seal: u8) -> Option<Self> {
        let hk = Hkdf::<Sha256>::new(Some(label), material);
        let mut okm = Zeroizing::new([0u8; 32]);
        hk.expand(label, okm.as_mut_slice()).ok()?;
        let key: &[u8; 32] = &okm;
        Some(Self { cipher: XChaCha20Poly1305::new(key.into()), seal })
    }

    /// The seal number of what this key seals and opens.
    #[must_use]
    pub fn seal_number(&self) -> u8 {
        self.seal
    }
}

/// A freshly sealed part.
pub struct Sealed {
    /// The seal number of the key it was sealed under.
    pub seal: u8,
    /// The nonce it was sealed under.
    pub nonce: [u8; NONCE_LEN],
    /// As long as the plaintext.
    pub ciphertext: Vec<u8>,
    /// The tag over AAD and ciphertext.
    pub tag: [u8; TAG_LEN],
}

/// A part as a record stores it.
#[derive(Clone, Copy)]
pub struct StoredPart<'a> {
    /// The seal number written with it.
    pub seal: u8,
    /// The stored nonce.
    pub nonce: &'a [u8; NONCE_LEN],
    /// The stored ciphertext.
    pub ciphertext: &'a [u8],
    /// The stored tag.
    pub tag: &'a [u8; TAG_LEN],
}

/// An opened part. No `Debug`; wiped on drop.
pub struct Opened(Zeroizing<Vec<u8>>);

impl Opened {
    /// The part's bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// SHA-256 over the given record bytes, in order: what a part is bound to beyond its place.
#[must_use]
pub fn context(chunks: &[&[u8]]) -> [u8; CONTEXT_LEN] {
    let mut hasher = Sha256::new();
    for chunk in chunks {
        hasher.update(chunk);
    }
    hasher.finalize().into()
}

fn aad(part: Part, place: &Place, context: &[u8; CONTEXT_LEN]) -> [u8; AAD_LEN] {
    let mut out = [0u8; AAD_LEN];
    out[..4].copy_from_slice(AAD_MAGIC);
    out[4] = part as u8;
    out[5..9].copy_from_slice(&place.id.to_le_bytes());
    out[9..17].copy_from_slice(&place.owner_service.to_le_bytes());
    out[17] = place.kind;
    out[18..].copy_from_slice(context);
    out
}

/// Seals `plain` as `part` of the item at `place`, with the key's seal number. `nonce` must be
/// 24 fresh random bytes; the caller refuses to seal when it has none.
#[must_use]
pub fn seal(
    key: &VaultKey,
    part: Part,
    place: &Place,
    context: &[u8; CONTEXT_LEN],
    nonce: &[u8; NONCE_LEN],
    plain: &[u8],
) -> Option<Sealed> {
    let mut ciphertext = Vec::with_capacity(plain.len());
    ciphertext.extend_from_slice(plain);
    let sealed = key.cipher.encrypt_inout_detached(
        &XNonce::from(*nonce),
        &aad(part, place, context),
        ciphertext.as_mut_slice().into(),
    );
    match sealed {
        Ok(tag) => Some(Sealed { seal: key.seal, nonce: *nonce, ciphertext, tag: tag.into() }),
        Err(_) => {
            // The buffer may hold plaintext; never hand it back or leave it.
            zeroize::Zeroize::zeroize(&mut ciphertext);
            None
        }
    }
}

fn open(
    key: &VaultKey,
    part: Part,
    place: &Place,
    context: &[u8; CONTEXT_LEN],
    stored: &StoredPart<'_>,
) -> Option<Opened> {
    if stored.seal != key.seal {
        return None;
    }
    let mut buf = Zeroizing::new(Vec::with_capacity(stored.ciphertext.len()));
    buf.extend_from_slice(stored.ciphertext);
    key.cipher
        .decrypt_inout_detached(
            &XNonce::from(*stored.nonce),
            &aad(part, place, context),
            buf.as_mut_slice().into(),
            &Tag::from(*stored.tag),
        )
        .ok()?;
    Some(Opened(buf))
}

/// Opens a stored `use` part.
#[must_use]
pub fn open_use(
    key: &VaultKey,
    place: &Place,
    context: &[u8; CONTEXT_LEN],
    stored: &StoredPart<'_>,
) -> Option<Opened> {
    open(key, Part::Use, place, context, stored)
}

/// Opens a stored `reveal` part. The vault calls it for a grant (RFC-0138 part 2) and when it
/// moves a part from one seal to the other; nothing else does.
#[must_use]
pub fn open_reveal(
    key: &VaultKey,
    place: &Place,
    context: &[u8; CONTEXT_LEN],
    stored: &StoredPart<'_>,
) -> Option<Opened> {
    open(key, Part::Reveal, place, context, stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: Place = Place { id: 7, owner_service: 0xA1, kind: 1 };
    const NONCE: [u8; NONCE_LEN] = [0x5A; NONCE_LEN];

    fn key(byte: u8) -> VaultKey {
        VaultKey::from_device_signature(&[byte; 64]).unwrap()
    }

    fn stored(sealed: &Sealed) -> StoredPart<'_> {
        StoredPart {
            seal: sealed.seal,
            nonce: &sealed.nonce,
            ciphertext: &sealed.ciphertext,
            tag: &sealed.tag,
        }
    }

    fn opens(
        key: &VaultKey,
        part: Part,
        place: &Place,
        ctx: &[u8; 32],
        s: &StoredPart<'_>,
    ) -> bool {
        open(key, part, place, ctx, s).is_some()
    }

    #[test]
    fn a_part_opens_under_its_own_place() {
        let ctx = context(&[b"header"]);
        let sealed = seal(&key(1), Part::Use, &PLACE, &ctx, &NONCE, b"the use part").unwrap();
        assert_ne!(sealed.ciphertext, b"the use part");
        assert_eq!(sealed.ciphertext.len(), b"the use part".len());
        let opened = open_use(&key(1), &PLACE, &ctx, &stored(&sealed));
        assert!(opened.is_some_and(|o| o.as_bytes() == b"the use part"));
    }

    #[test]
    fn test_reject_a_part_under_another_place_part_or_context() {
        let ctx = context(&[b"header"]);
        let k = key(1);
        let sealed = seal(&k, Part::Use, &PLACE, &ctx, &NONCE, b"the use part").unwrap();
        let s = stored(&sealed);
        assert!(opens(&k, Part::Use, &PLACE, &ctx, &s));
        assert!(!opens(&k, Part::Reveal, &PLACE, &ctx, &s));
        assert!(!opens(&k, Part::Use, &Place { id: 8, ..PLACE }, &ctx, &s));
        assert!(!opens(&k, Part::Use, &Place { owner_service: 0xA2, ..PLACE }, &ctx, &s));
        assert!(!opens(&k, Part::Use, &Place { kind: 2, ..PLACE }, &ctx, &s));
        assert!(!opens(&k, Part::Use, &PLACE, &context(&[b"headex"]), &s));
        assert!(!opens(&key(2), Part::Use, &PLACE, &ctx, &s));
    }

    #[test]
    fn test_reject_another_seal_number_and_any_flipped_byte() {
        let ctx = context(&[]);
        let k = key(1);
        let sealed = seal(&k, Part::Use, &PLACE, &ctx, &NONCE, b"the use part").unwrap();
        for seal_no in [SEAL_ABSENT, 2, 3, 0xFF] {
            let s = StoredPart { seal: seal_no, ..stored(&sealed) };
            assert!(open_use(&k, &PLACE, &ctx, &s).is_none(), "seal {seal_no}");
        }
        for i in 0..NONCE_LEN {
            let mut nonce = sealed.nonce;
            nonce[i] ^= 1;
            let s = StoredPart { nonce: &nonce, ..stored(&sealed) };
            assert!(open_use(&k, &PLACE, &ctx, &s).is_none());
        }
        for i in 0..sealed.ciphertext.len() {
            let mut ct = sealed.ciphertext.clone();
            ct[i] ^= 0x80;
            let s = StoredPart { ciphertext: &ct, ..stored(&sealed) };
            assert!(open_use(&k, &PLACE, &ctx, &s).is_none());
        }
        for i in 0..TAG_LEN {
            let mut tag = sealed.tag;
            tag[i] ^= 1;
            let s = StoredPart { tag: &tag, ..stored(&sealed) };
            assert!(open_use(&k, &PLACE, &ctx, &s).is_none());
        }
        let short = &sealed.ciphertext[..sealed.ciphertext.len() - 1];
        let s = StoredPart { ciphertext: short, ..stored(&sealed) };
        assert!(open_use(&k, &PLACE, &ctx, &s).is_none());
    }

    #[test]
    fn the_key_is_derived_and_the_context_is_ordered() {
        // Same signature, same key; the nonce alone changes the ciphertext.
        let ctx = context(&[b"a", b"b"]);
        assert_eq!(ctx, context(&[b"ab"]));
        assert_ne!(ctx, context(&[b"ba"]));
        let a = seal(&key(1), Part::Use, &PLACE, &ctx, &NONCE, b"same").unwrap();
        let b = seal(&key(1), Part::Use, &PLACE, &ctx, &NONCE, b"same").unwrap();
        let c = seal(&key(1), Part::Use, &PLACE, &ctx, &[0x5B; NONCE_LEN], b"same").unwrap();
        assert_eq!((&a.ciphertext, a.tag), (&b.ciphertext, b.tag));
        assert_ne!(a.ciphertext, c.ciphertext);
    }

    #[test]
    fn test_reject_a_part_under_the_other_seal() {
        let ctx = context(&[b"header"]);
        let device = key(1);
        let user = VaultKey::from_user_key(&[9; 32]).unwrap();
        assert_eq!((device.seal_number(), user.seal_number()), (1, 3));
        let sealed = seal(&user, Part::Reveal, &PLACE, &ctx, &NONCE, b"as typed").unwrap();
        assert_eq!(sealed.seal, SEAL_USER_KEY);
        let opened = open_reveal(&user, &PLACE, &ctx, &stored(&sealed));
        assert!(opened.is_some_and(|o| o.as_bytes() == b"as typed"));
        // Another user's key, the device's key, the number rewritten: none opens it.
        let other = VaultKey::from_user_key(&[8; 32]).unwrap();
        assert!(open_reveal(&other, &PLACE, &ctx, &stored(&sealed)).is_none());
        assert!(open_reveal(&device, &PLACE, &ctx, &stored(&sealed)).is_none());
        let renumbered = StoredPart { seal: SEAL_DEVICE_SOFTWARE, ..stored(&sealed) };
        assert!(open_reveal(&device, &PLACE, &ctx, &renumbered).is_none());
        assert!(open_reveal(&user, &PLACE, &ctx, &renumbered).is_none());
    }
}
