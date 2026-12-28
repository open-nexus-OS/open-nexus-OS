// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The stored form of a vault item (RFC-0138 part 1) and its total decoder
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable at rest (version 1)
//! TEST_COVERAGE: unit tests below (roundtrip, every truncation, every bound);
//!   tests/vault_contract.rs (every flipped byte through the vault)
//!
//! PUBLIC API:
//!   - Header / encode_header: the clear part of a record
//!   - encode_part: one sealed part, or the absent one
//!   - decode: untrusted bytes -> Record (a borrowed view), or `None`
//!   - reveal_context / use_context: the record bytes a part's seal is bound to
//!
//! LAYOUT (little-endian):
//!   `ver:u8 = 1 | kind:u8 (not 0) | owner_service:u64 | owner_user: len:u8 (0..=64), bytes |
//!    readers: count:u8 (0..=2), u64 each | label: len:u8 (1..=64), bytes | part use |
//!    part reveal`
//!   a part: `seal:u8 | nonce[24] | len:u16 | ciphertext[len] | tag[16]`; the absent part is
//!   the one byte `seal = 0`. `len` is 1..=128 for use, 1..=256 for reveal. One part at least.
//!   `seal` is 1 (the device key) or, for a reveal part after its user proved the login
//!   password, 3 (the user's vault key).
//!
//! INVARIANTS:
//!   - `decode` is total: every length is checked against its bound and against the bytes
//!     left, trailing bytes are refused, nothing panics. The bytes come from the disk.
//!   - The clear header is not secret and not trusted by itself: both parts' seals cover it
//!     (`reveal_context`), and the use part's seal also covers the stored reveal part
//!     (`use_context`), so a use part opens only inside the record it was written in.
//!   - No type here has `Debug`: a header carries the label and the owning user's name.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::vec::Vec;

use nexus_wire::codec::Reader;
use nexus_wire::vault::{Readers, MAX_LABEL_LEN, MAX_READERS, MAX_REVEAL_LEN, MAX_USE_LEN};

use super::seal::{self, Sealed, StoredPart, CONTEXT_LEN, NONCE_LEN, SEAL_ABSENT, TAG_LEN};

/// The record version this code writes and reads.
pub const RECORD_VERSION: u8 = 1;
/// Longest owning user's name in bytes (empty = nobody).
pub const MAX_OWNER_USER_LEN: usize = 64;

const MAX_HEADER_LEN: usize =
    1 + 1 + 8 + 1 + MAX_OWNER_USER_LEN + 1 + MAX_READERS * 8 + 1 + MAX_LABEL_LEN;
const PART_OVERHEAD: usize = 1 + NONCE_LEN + 2 + TAG_LEN;
/// Length of the largest record; the store's value bound must hold it.
pub const MAX_RECORD_LEN: usize =
    MAX_HEADER_LEN + PART_OVERHEAD + MAX_USE_LEN + PART_OVERHEAD + MAX_REVEAL_LEN;

/// The clear part of a record.
#[derive(Clone, Copy)]
pub struct Header<'a> {
    /// What the item is; never 0.
    pub kind: u8,
    /// The kernel's sender id of the service that stored the item.
    pub owner_service: u64,
    /// The user that was active at the put (empty = nobody).
    pub owner_user: &'a [u8],
    /// The services that may get the use part.
    pub readers: Readers,
    /// What a person calls the item.
    pub label: &'a [u8],
}

/// A decoded record: views into the stored bytes.
pub struct Record<'a> {
    /// The clear header's fields.
    pub header: Header<'a>,
    /// The clear header exactly as stored.
    pub header_bytes: &'a [u8],
    /// The use part, if the item has one.
    pub use_part: Option<StoredPart<'a>>,
    /// The use part exactly as stored (one byte for the absent part).
    pub use_bytes: &'a [u8],
    /// The reveal part, if the item has one.
    pub reveal: Option<StoredPart<'a>>,
    /// The reveal part exactly as stored (one byte for the absent part).
    pub reveal_bytes: &'a [u8],
}

impl Record<'_> {
    /// What this record's use part is bound to.
    #[must_use]
    pub fn use_context(&self) -> [u8; CONTEXT_LEN] {
        use_context(self.header_bytes, self.reveal_bytes)
    }
}

/// What a reveal part is bound to beyond its place: the clear header.
#[must_use]
pub fn reveal_context(header_bytes: &[u8]) -> [u8; CONTEXT_LEN] {
    seal::context(&[header_bytes])
}

/// What a use part is bound to beyond its place: the clear header and the stored reveal part
/// (which is therefore sealed first).
#[must_use]
pub fn use_context(header_bytes: &[u8], reveal_bytes: &[u8]) -> [u8; CONTEXT_LEN] {
    seal::context(&[header_bytes, reveal_bytes])
}

/// Appends the clear header. `None` (nothing appended) for a field out of its bound.
#[must_use]
pub fn encode_header(header: &Header<'_>, out: &mut Vec<u8>) -> Option<()> {
    if header.kind == 0
        || header.owner_user.len() > MAX_OWNER_USER_LEN
        || header.label.is_empty()
        || header.label.len() > MAX_LABEL_LEN
    {
        return None;
    }
    let readers = header.readers.as_slice();
    out.push(RECORD_VERSION);
    out.push(header.kind);
    out.extend_from_slice(&header.owner_service.to_le_bytes());
    out.push(header.owner_user.len() as u8);
    out.extend_from_slice(header.owner_user);
    out.push(readers.len() as u8);
    for id in readers {
        out.extend_from_slice(&id.to_le_bytes());
    }
    out.push(header.label.len() as u8);
    out.extend_from_slice(header.label);
    Some(())
}

/// Appends one part with its seal number: a sealed one, or the absent part for `None`. `None`
/// (nothing appended) for a ciphertext that is empty or longer than `max_len`.
#[must_use]
pub fn encode_part(part: Option<&Sealed>, max_len: usize, out: &mut Vec<u8>) -> Option<()> {
    let Some(part) = part else {
        out.push(SEAL_ABSENT);
        return Some(());
    };
    let len = part.ciphertext.len();
    if len == 0 || len > max_len {
        return None;
    }
    let len = u16::try_from(len).ok()?;
    out.push(part.seal);
    out.extend_from_slice(&part.nonce);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&part.ciphertext);
    out.extend_from_slice(&part.tag);
    Some(())
}

fn take_part<'a>(r: &mut Reader<'a>, max_len: usize) -> Option<Option<StoredPart<'a>>> {
    let seal_no = r.take_u8()?;
    if seal_no == SEAL_ABSENT {
        return Some(None);
    }
    let nonce = <&[u8; NONCE_LEN]>::try_from(r.take_bytes(NONCE_LEN)?).ok()?;
    let ciphertext = r.take_len16_bytes(1, max_len)?;
    let tag = <&[u8; TAG_LEN]>::try_from(r.take_bytes(TAG_LEN)?).ok()?;
    Some(Some(StoredPart { seal: seal_no, nonce, ciphertext, tag }))
}

/// Decodes stored bytes. Total: `None` for anything that is not exactly one version-1 record.
/// A seal number this code does not know is kept as stored; the seal refuses to open it.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<Record<'_>> {
    let mut r = Reader::new(bytes);
    r.expect_u8(RECORD_VERSION)?;
    let kind = r.take_nz_u8()?;
    let owner_service = r.take_u64le()?;
    let owner_user = r.take_len8_bytes(0, MAX_OWNER_USER_LEN)?;
    let count = usize::from(r.take_u8()?);
    if count > MAX_READERS {
        return None;
    }
    let mut ids = [0u64; MAX_READERS];
    for slot in ids.iter_mut().take(count) {
        *slot = r.take_u64le()?;
    }
    let readers = Readers::new(&ids[..count])?;
    let label = r.take_len8_bytes(1, MAX_LABEL_LEN)?;
    let header_end = r.pos();
    let use_part = take_part(&mut r, MAX_USE_LEN)?;
    let use_end = r.pos();
    let reveal = take_part(&mut r, MAX_REVEAL_LEN)?;
    r.finish_exact()?;
    if use_part.is_none() && reveal.is_none() {
        return None;
    }
    Some(Record {
        header: Header { kind, owner_service, owner_user, readers, label },
        header_bytes: bytes.get(..header_end)?,
        use_part,
        use_bytes: bytes.get(header_end..use_end)?,
        reveal,
        reveal_bytes: bytes.get(use_end..)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(len: usize) -> Sealed {
        let (nonce, tag) = ([0x11; NONCE_LEN], [0x33; TAG_LEN]);
        Sealed { seal: seal::SEAL_DEVICE_SOFTWARE, nonce, ciphertext: vec![0x22; len], tag }
    }

    fn header() -> Header<'static> {
        Header {
            kind: 1,
            owner_service: 0xA1,
            owner_user: b"user",
            readers: Readers::new(&[0xB1, 0xB2]).unwrap(),
            label: b"label",
        }
    }

    fn record(use_len: Option<usize>, reveal_len: Option<usize>) -> Vec<u8> {
        let mut out = Vec::new();
        encode_header(&header(), &mut out).unwrap();
        encode_part(use_len.map(sealed).as_ref(), MAX_USE_LEN, &mut out).unwrap();
        encode_part(reveal_len.map(sealed).as_ref(), MAX_REVEAL_LEN, &mut out).unwrap();
        out
    }

    #[test]
    fn a_record_roundtrips() {
        let bytes = record(Some(32), Some(9));
        let Some(rec) = decode(&bytes) else { panic!("must decode") };
        assert_eq!(rec.header.kind, 1);
        assert_eq!(rec.header.owner_service, 0xA1);
        assert_eq!(rec.header.owner_user, b"user");
        assert_eq!(rec.header.readers.as_slice(), &[0xB1, 0xB2]);
        assert_eq!(rec.header.label, b"label");
        let (Some(u), Some(v)) = (rec.use_part, rec.reveal) else { panic!("both parts") };
        assert_eq!((u.seal, u.ciphertext.len(), v.ciphertext.len()), (1, 32, 9));
        assert_eq!(u.nonce, &[0x11; NONCE_LEN]);
        assert_eq!(v.tag, &[0x33; TAG_LEN]);
        let whole = [rec.header_bytes, rec.use_bytes, rec.reveal_bytes].concat();
        assert_eq!(whole, bytes);
        assert_eq!(rec.use_context(), seal::context(&[rec.header_bytes, rec.reveal_bytes]));
    }

    #[test]
    fn the_bounds_decode_and_one_part_is_enough() {
        let mut out = Vec::new();
        let user = [b'u'; MAX_OWNER_USER_LEN];
        let label = [b'l'; MAX_LABEL_LEN];
        let h = Header { owner_user: &user, label: &label, ..header() };
        encode_header(&h, &mut out).unwrap();
        encode_part(Some(&sealed(MAX_USE_LEN)), MAX_USE_LEN, &mut out).unwrap();
        encode_part(Some(&sealed(MAX_REVEAL_LEN)), MAX_REVEAL_LEN, &mut out).unwrap();
        assert_eq!(out.len(), MAX_RECORD_LEN);
        assert!(decode(&out).is_some());

        let only_use = record(Some(1), None);
        assert!(decode(&only_use).is_some_and(|r| r.reveal.is_none() && r.reveal_bytes == [0]));
        let only_reveal = record(None, Some(1));
        assert!(decode(&only_reveal).is_some_and(|r| r.use_part.is_none() && r.use_bytes == [0]));
        let nobody = Header { owner_user: &[], readers: Readers::NONE, ..header() };
        let mut out = Vec::new();
        encode_header(&nobody, &mut out).unwrap();
        encode_part(Some(&sealed(4)), MAX_USE_LEN, &mut out).unwrap();
        encode_part(None, MAX_REVEAL_LEN, &mut out).unwrap();
        assert!(decode(&out).is_some_and(|r| r.header.owner_user.is_empty()));
    }

    #[test]
    fn test_reject_every_truncation_and_a_trailing_byte() {
        for bytes in [record(Some(32), Some(9)), record(Some(5), None), record(None, Some(5))] {
            for cut in 0..bytes.len() {
                assert!(decode(&bytes[..cut]).is_none(), "cut to {cut}");
            }
            let mut longer = bytes.clone();
            longer.push(0);
            assert!(decode(&longer).is_none());
        }
    }

    #[test]
    fn test_reject_fields_out_of_bounds() {
        let mut out = Vec::new();
        assert!(encode_header(&Header { kind: 0, ..header() }, &mut out).is_none());
        assert!(encode_header(&Header { label: &[], ..header() }, &mut out).is_none());
        assert!(encode_header(&Header { label: &[0; MAX_LABEL_LEN + 1], ..header() }, &mut out)
            .is_none());
        let user = [0u8; MAX_OWNER_USER_LEN + 1];
        assert!(encode_header(&Header { owner_user: &user, ..header() }, &mut out).is_none());
        assert!(encode_part(Some(&sealed(0)), MAX_USE_LEN, &mut out).is_none());
        assert!(encode_part(Some(&sealed(MAX_USE_LEN + 1)), MAX_USE_LEN, &mut out).is_none());
        assert!(out.is_empty());

        let good = record(Some(4), Some(4));
        assert!(decode(&good).is_some());
        let patched = |at: usize, value: u8| {
            let mut bytes = good.clone();
            bytes[at] = value;
            decode(&bytes).is_none()
        };
        assert!(patched(0, 2), "another version");
        assert!(patched(0, 0), "version 0");
        assert!(patched(1, 0), "kind 0");
        assert!(patched(10, MAX_OWNER_USER_LEN as u8 + 1), "a longer owner name");
        assert!(patched(15, 3), "three readers");
        assert!(patched(32, 0), "an empty label");
        assert!(patched(32, MAX_LABEL_LEN as u8 + 1), "a longer label");
        // No part at all: the header and two absent parts.
        let mut none = Vec::new();
        encode_header(&header(), &mut none).unwrap();
        none.extend_from_slice(&[SEAL_ABSENT, SEAL_ABSENT]);
        assert!(decode(&none).is_none());
        // A use part of 65 bytes fits the reveal bound only.
        let mut long = Vec::new();
        encode_header(&header(), &mut long).unwrap();
        encode_part(Some(&sealed(MAX_USE_LEN + 1)), MAX_REVEAL_LEN, &mut long).unwrap();
        long.push(SEAL_ABSENT);
        assert!(decode(&long).is_none());
        // A part of length 0 is not the absent part.
        let mut empty = Vec::new();
        encode_header(&header(), &mut empty).unwrap();
        empty.push(1);
        empty.extend_from_slice(&[0x11; NONCE_LEN]);
        empty.extend_from_slice(&[0, 0]);
        empty.extend_from_slice(&[0x33; TAG_LEN]);
        empty.push(SEAL_ABSENT);
        assert!(decode(&empty).is_none());
    }

    #[test]
    fn an_unknown_seal_number_decodes_and_is_kept() {
        let mut bytes = record(Some(4), None);
        let at = decode(&bytes).map(|r| r.header_bytes.len());
        let Some(at) = at else { panic!("must decode") };
        bytes[at] = 3;
        assert!(decode(&bytes).is_some_and(|r| r.use_part.is_some_and(|p| p.seal == 3)));
    }
}
