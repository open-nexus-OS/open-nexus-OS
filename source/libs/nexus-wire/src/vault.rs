// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The vault's wire (RFC-0138). It is keystored's `KS` wire, version 1: these ops sit
//! beside keystored's own (`keystored::protocol`), and every answer has keystored's shape
//! `[K, S, 1, op|0x80, status, val_len:u16le, val...]`.
//!
//! An item has a `use` part (a named reader service works with it) and a `reveal` part (a person
//! may see it again, after the login password: [`user`]). `ITEM_PUT` carries both in the clear
//! over the kernel's IPC, so its request type has no `Debug` and nothing here formats a field.
//!
//! Who asks is the kernel's sender id, never a field of a frame.

use crate::codec::{self, Reader, Writer};

pub mod user;

/// First magic byte (`'K'`).
pub const MAGIC0: u8 = b'K';
/// Second magic byte (`'S'`).
pub const MAGIC1: u8 = b'S';
/// Protocol version.
pub const VERSION: u8 = 1;

/// Store an item. Needs `vault.store`; the sender becomes the item's owner service.
pub const OP_ITEM_PUT: u8 = 20;
/// Hand out an item's `use` part. Needs `vault.use` and the sender among the item's readers.
pub const OP_ITEM_USE: u8 = 21;
/// Delete an item. The owner service only.
pub const OP_ITEM_DEL: u8 = 22;
/// Whether a user has a login password, and how long until the next attempt. Needs `vault.prove`.
pub const OP_USER_STATE: u8 = 23;
/// Set, change or remove the active user's login password. Needs `vault.credential`.
pub const OP_USER_SET: u8 = 24;
/// Prove a login password; the answer is a grant. Needs `vault.prove`.
pub const OP_PROVE: u8 = 25;
/// Show an item's `reveal` part against a grant. Needs `vault.reveal`.
pub const OP_ITEM_REVEAL: u8 = 26;
/// Whether this login may start a session. Needs `vault.login`.
pub const OP_LOGIN_CHECK: u8 = 27;
/// The active user's items, without their secrets. Needs `vault.list`.
pub const OP_ITEM_LIST: u8 = 28;

/// Operation succeeded.
pub const STATUS_OK: u8 = 0;
/// No item under this id.
pub const STATUS_NOT_FOUND: u8 = 1;
/// The request frame was malformed.
pub const STATUS_MALFORMED: u8 = 2;
/// A field is longer than its bound.
pub const STATUS_TOO_LARGE: u8 = 3;
/// The op is unknown.
pub const STATUS_UNSUPPORTED: u8 = 4;
/// The sender may not do this.
pub const STATUS_DENY: u8 = 5;
/// The vault holds as many items as it may (in all, or of this owner).
pub const STATUS_FULL: u8 = 6;
/// No entropy, no device key, no memory, or the store did not answer: nothing was sealed or
/// written, and no attempt was counted.
pub const STATUS_UNAVAILABLE: u8 = 7;
/// The password does not open; the value is the wait before the next attempt.
pub const STATUS_WRONG: u8 = 8;
/// The attempt was not taken; the value is the wait before the next one.
pub const STATUS_WAIT: u8 = 9;
// 10..=12 are keystored's own (`keystored::protocol`).
/// The user's credential is there and no copy of it opens.
pub const STATUS_DAMAGED: u8 = 13;

/// The kind of an item that is a WiFi network's key and passphrase (RFC-0138's table of kinds).
pub const KIND_NETWORK_KEY: u8 = 1;

/// Most reader services an item names.
pub const MAX_READERS: usize = 2;
/// Longest label in bytes; a label is never empty.
pub const MAX_LABEL_LEN: usize = 64;
/// Longest `use` part in bytes. A WiFi network's is 32 (the WPA2 key), 64 (the WPA3 point) or 96
/// (both, RFC-0136).
pub const MAX_USE_LEN: usize = 128;
/// Longest `reveal` part in bytes.
pub const MAX_REVEAL_LEN: usize = 256;

/// Length of the largest `ITEM_PUT` request frame.
pub const ITEM_PUT_MAX_LEN: usize =
    4 + 1 + 1 + MAX_READERS * 8 + 1 + MAX_LABEL_LEN + 1 + MAX_USE_LEN + 2 + MAX_REVEAL_LEN;
/// Longest `ITEM_USE` answer value: the kind and the part.
pub const USE_VALUE_MAX_LEN: usize = 1 + MAX_USE_LEN;
/// Longest answer value of any op (`ITEM_LIST`).
pub const MAX_VALUE_LEN: usize = user::LIST_VALUE_MAX_LEN;
/// Length of the largest answer frame.
pub const RSP_MAX_LEN: usize = 7 + MAX_VALUE_LEN;
/// Length of the `ITEM_PUT` answer value: `id:u32le, persisted:u8`.
pub const PUT_VALUE_LEN: usize = 5;

/// The reader services of an item: at most [`MAX_READERS`] kernel service ids.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Readers {
    ids: [u64; MAX_READERS],
    count: u8,
}

impl Readers {
    /// No reader: the item's `use` part goes to nobody.
    pub const NONE: Self = Self { ids: [0; MAX_READERS], count: 0 };

    /// `None` for more than [`MAX_READERS`] ids.
    #[must_use]
    pub fn new(ids: &[u64]) -> Option<Self> {
        if ids.len() > MAX_READERS {
            return None;
        }
        let mut out = Self::NONE;
        for (slot, id) in out.ids.iter_mut().zip(ids) {
            *slot = *id;
        }
        out.count = ids.len() as u8;
        Some(out)
    }

    /// The ids, in the order given.
    #[must_use]
    pub fn as_slice(&self) -> &[u64] {
        &self.ids[..usize::from(self.count).min(MAX_READERS)]
    }

    /// True if `service` is one of the readers.
    #[must_use]
    pub fn names(&self, service: u64) -> bool {
        self.as_slice().contains(&service)
    }
}

/// An `ITEM_PUT` request. Deliberately without `Debug`: `use_part` and `reveal` are secrets and
/// `label` names what they open.
pub struct ItemPut<'a> {
    /// What the item is (1 = network key); never 0.
    pub kind: u8,
    /// The services that may get the `use` part.
    pub readers: Readers,
    /// What a person calls the item, 1..=[`MAX_LABEL_LEN`] bytes.
    pub label: &'a [u8],
    /// What a reader service works with, 0..=[`MAX_USE_LEN`] bytes (empty = no such part).
    pub use_part: &'a [u8],
    /// What a person may see again, 0..=[`MAX_REVEAL_LEN`] bytes (empty = no such part).
    pub reveal: &'a [u8],
}

/// Encodes an `ITEM_PUT` request:
/// `[K, S, 1, 20, kind, n:u8, reader:u64le * n, label_len:u8, label, use_len:u8, use,
///   reveal_len:u16le, reveal]`. `None` for a field out of its bound, kind 0, both parts empty,
/// or a buffer shorter than the frame ([`ITEM_PUT_MAX_LEN`] always fits).
pub fn encode_item_put(req: &ItemPut<'_>, out: &mut [u8]) -> Option<usize> {
    if req.use_part.is_empty() && req.reveal.is_empty() {
        return None;
    }
    let mut w = Writer::new(out);
    codec::put_hdr(&mut w, MAGIC0, MAGIC1, VERSION, OP_ITEM_PUT)?;
    w.put_nz_u8(req.kind)?;
    let readers = req.readers.as_slice();
    w.put_u8(readers.len() as u8)?;
    for id in readers {
        w.put_u64le(*id)?;
    }
    w.put_len8_bytes(req.label, 1, MAX_LABEL_LEN)?;
    w.put_len8_bytes(req.use_part, 0, MAX_USE_LEN)?;
    w.put_len16_bytes(req.reveal, 0, MAX_REVEAL_LEN)?;
    Some(w.pos())
}

/// Decodes an `ITEM_PUT` request; fail-closed and exact-length. The fields borrow the frame.
pub fn decode_item_put(frame: &[u8]) -> Option<ItemPut<'_>> {
    let mut r = Reader::new(frame);
    codec::check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, OP_ITEM_PUT)?;
    let kind = r.take_nz_u8()?;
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
    let use_part = r.take_len8_bytes(0, MAX_USE_LEN)?;
    let reveal = r.take_len16_bytes(0, MAX_REVEAL_LEN)?;
    r.finish_exact()?;
    if use_part.is_empty() && reveal.is_empty() {
        return None;
    }
    Some(ItemPut { kind, readers, label, use_part, reveal })
}

/// Decodes the request opcode after the magic and version guard.
pub fn decode_request_op(frame: &[u8]) -> Option<u8> {
    codec::request_op(frame, MAGIC0, MAGIC1, VERSION)
}

crate::frames! {
    protocol(magic0 = MAGIC0, magic1 = MAGIC1, version = VERSION);

    /// `ITEM_USE` request: `[K, S, 1, 21, id:u32le]`.
    request fixed encode_item_use / decode_item_use (op = OP_ITEM_USE) {
        id: u32le,
    }
    /// `ITEM_DEL` request: `[K, S, 1, 22, id:u32le]`.
    request fixed encode_item_del / decode_item_del (op = OP_ITEM_DEL) {
        id: u32le,
    }
    /// An answer, keystored's shape: `[K, S, 1, op|0x80, status, val_len:u16le, val...]`;
    /// decodes to `(status, value)`.
    reply encode_rsp / decode_rsp (op = caller) {
        status: u8,
        value: bytes16(min = 0, max = MAX_VALUE_LEN),
    }
}

/// The value of an `ITEM_PUT` answer: `id:u32le, persisted:u8`. `persisted` is false when the
/// item lives only until the next start (the store had no disk).
#[must_use]
pub fn encode_put_value(id: u32, persisted: bool) -> [u8; PUT_VALUE_LEN] {
    let id = id.to_le_bytes();
    [id[0], id[1], id[2], id[3], u8::from(persisted)]
}

/// Decodes the value of an `ITEM_PUT` answer to `(id, persisted)`.
pub fn decode_put_value(value: &[u8]) -> Option<(u32, bool)> {
    let mut r = Reader::new(value);
    let id = r.take_u32le()?;
    let persisted = match r.take_u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    r.finish_exact()?;
    Some((id, persisted))
}

/// Writes the value of an `ITEM_USE` answer, `kind:u8, use bytes`, and returns its length.
pub fn encode_use_value(kind: u8, use_part: &[u8], out: &mut [u8]) -> Option<usize> {
    if use_part.is_empty() || use_part.len() > MAX_USE_LEN {
        return None;
    }
    let mut w = Writer::new(out);
    w.put_nz_u8(kind)?;
    w.put_bytes(use_part)?;
    Some(w.pos())
}

/// Decodes the value of an `ITEM_USE` answer to `(kind, use bytes)`.
pub fn decode_use_value(value: &[u8]) -> Option<(u8, &[u8])> {
    let mut r = Reader::new(value);
    let kind = r.take_nz_u8()?;
    let rest = r.remaining();
    if rest == 0 || rest > MAX_USE_LEN {
        return None;
    }
    let use_part = r.take_bytes(rest)?;
    Some((kind, use_part))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ItemPut<'static> {
        ItemPut {
            kind: 1,
            readers: Readers::new(&[0x1122_3344_5566_7788, 9]).unwrap(),
            label: b"net",
            use_part: &[0xAA, 0xBB],
            reveal: b"pw",
        }
    }

    #[test]
    fn item_put_golden_and_roundtrip() {
        let mut buf = [0u8; ITEM_PUT_MAX_LEN];
        let len = encode_item_put(&sample(), &mut buf).unwrap();
        #[rustfmt::skip]
        let golden = [
            b'K', b'S', 1, 20, 1, 2,
            0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
            9, 0, 0, 0, 0, 0, 0, 0,
            3, b'n', b'e', b't',
            2, 0xAA, 0xBB,
            2, 0, b'p', b'w',
        ];
        assert_eq!(&buf[..len], &golden);
        let Some(got) = decode_item_put(&buf[..len]) else { panic!("golden must decode") };
        assert_eq!(got.kind, 1);
        assert_eq!(got.readers.as_slice(), &[0x1122_3344_5566_7788, 9]);
        assert!(got.readers.names(9) && !got.readers.names(10));
        assert_eq!(
            (got.label, got.use_part, got.reveal),
            (&b"net"[..], &[0xAA, 0xBB][..], &b"pw"[..])
        );
    }

    #[test]
    fn item_put_accepts_its_bounds() {
        let label = [b'l'; MAX_LABEL_LEN];
        let use_part = [1u8; MAX_USE_LEN];
        let reveal = [2u8; MAX_REVEAL_LEN];
        let req = ItemPut {
            kind: 255,
            readers: Readers::NONE,
            label: &label,
            use_part: &use_part,
            reveal: &reveal,
        };
        let mut buf = [0u8; ITEM_PUT_MAX_LEN];
        let len = encode_item_put(&req, &mut buf).unwrap();
        assert_eq!(len, ITEM_PUT_MAX_LEN - MAX_READERS * 8);
        assert!(decode_item_put(&buf[..len]).is_some());
        // One part alone is an item.
        let only_use = ItemPut { reveal: &[], ..sample() };
        let len = encode_item_put(&only_use, &mut buf).unwrap();
        assert!(decode_item_put(&buf[..len]).is_some_and(|r| r.reveal.is_empty()));
        let only_reveal = ItemPut { use_part: &[], ..sample() };
        let len = encode_item_put(&only_reveal, &mut buf).unwrap();
        assert!(decode_item_put(&buf[..len]).is_some_and(|r| r.use_part.is_empty()));
    }

    #[test]
    fn test_reject_item_put_out_of_bounds() {
        let mut buf = [0u8; ITEM_PUT_MAX_LEN + 8];
        let long_label = [b'l'; MAX_LABEL_LEN + 1];
        let long_use = [1u8; MAX_USE_LEN + 1];
        let long_reveal = [2u8; MAX_REVEAL_LEN + 1];
        assert!(encode_item_put(&ItemPut { label: &long_label, ..sample() }, &mut buf).is_none());
        assert!(encode_item_put(&ItemPut { label: &[], ..sample() }, &mut buf).is_none());
        assert!(encode_item_put(&ItemPut { use_part: &long_use, ..sample() }, &mut buf).is_none());
        assert!(encode_item_put(&ItemPut { reveal: &long_reveal, ..sample() }, &mut buf).is_none());
        assert!(encode_item_put(&ItemPut { kind: 0, ..sample() }, &mut buf).is_none());
        assert!(encode_item_put(&ItemPut { use_part: &[], reveal: &[], ..sample() }, &mut buf)
            .is_none());
        assert!(Readers::new(&[1, 2, 3]).is_none());

        // The same refusals on the decode side, from hand-made frames.
        let hdr = [b'K', b'S', 1, OP_ITEM_PUT];
        let frame = |tail: &[u8]| {
            let mut v = hdr.to_vec();
            v.extend_from_slice(tail);
            v
        };
        // kind 0
        assert!(decode_item_put(&frame(&[0, 0, 1, b'l', 1, 7, 0, 0])).is_none());
        // three readers
        let mut three = vec![1, 3];
        three.extend_from_slice(&[0u8; 24]);
        three.extend_from_slice(&[1, b'l', 1, 7, 0, 0]);
        assert!(decode_item_put(&frame(&three)).is_none());
        // empty label
        assert!(decode_item_put(&frame(&[1, 0, 0, 1, 7, 0, 0])).is_none());
        // both parts empty
        assert!(decode_item_put(&frame(&[1, 0, 1, b'l', 0, 0, 0])).is_none());
        // a use part of one byte more than its bound
        let mut long = vec![1, 0, 1, b'l', MAX_USE_LEN as u8 + 1];
        long.extend_from_slice(&[7u8; MAX_USE_LEN + 1]);
        long.extend_from_slice(&[0, 0]);
        assert!(decode_item_put(&frame(&long)).is_none());
        // a reveal part of 257 bytes
        let mut long = vec![1, 0, 1, b'l', 0, 1, 1];
        long.extend_from_slice(&[7u8; 257]);
        assert!(decode_item_put(&frame(&long)).is_none());
        // a trailing byte
        assert!(decode_item_put(&frame(&[1, 0, 1, b'l', 1, 7, 0, 0])).is_some());
        assert!(decode_item_put(&frame(&[1, 0, 1, b'l', 1, 7, 0, 0, 0])).is_none());
    }

    #[test]
    fn id_requests_golden() {
        assert_eq!(encode_item_use(0x0403_0201), [b'K', b'S', 1, 21, 1, 2, 3, 4]);
        assert_eq!(encode_item_del(7), [b'K', b'S', 1, 22, 7, 0, 0, 0]);
        assert_eq!(decode_item_use(&encode_item_use(9)), Some(9));
        assert_eq!(decode_item_del(&encode_item_del(u32::MAX)), Some(u32::MAX));
        // One op's frame is not the other's.
        assert_eq!(decode_item_del(&encode_item_use(9)), None);
        assert_eq!(decode_request_op(&encode_item_use(9)), Some(OP_ITEM_USE));
    }

    #[test]
    fn the_ops_are_append_only() {
        assert_eq!([OP_ITEM_PUT, OP_ITEM_USE, OP_ITEM_DEL], [20, 21, 22]);
        assert_eq!(
            [OP_USER_STATE, OP_USER_SET, OP_PROVE, OP_ITEM_REVEAL, OP_LOGIN_CHECK, OP_ITEM_LIST],
            [23, 24, 25, 26, 27, 28]
        );
    }

    #[test]
    fn answers_golden_and_roundtrip() {
        let mut buf = [0u8; RSP_MAX_LEN];
        let value = encode_put_value(0x0102_0304, true);
        let len = encode_rsp(OP_ITEM_PUT, STATUS_OK, &value, &mut buf).unwrap();
        assert_eq!(&buf[..len], &[b'K', b'S', 1, 20 | 0x80, 0, 5, 0, 4, 3, 2, 1, 1]);
        let (status, got) = decode_rsp(OP_ITEM_PUT, &buf[..len]).unwrap();
        assert_eq!((status, decode_put_value(got)), (STATUS_OK, Some((0x0102_0304, true))));
        assert_eq!(decode_put_value(&encode_put_value(3, false)), Some((3, false)));

        let mut value = [0u8; USE_VALUE_MAX_LEN];
        let vlen = encode_use_value(1, &[9u8; MAX_USE_LEN], &mut value).unwrap();
        assert_eq!(vlen, USE_VALUE_MAX_LEN);
        let len = encode_rsp(OP_ITEM_USE, STATUS_OK, &value[..vlen], &mut buf).unwrap();
        let (_, got) = decode_rsp(OP_ITEM_USE, &buf[..len]).unwrap();
        assert_eq!(decode_use_value(got), Some((1, &[9u8; MAX_USE_LEN][..])));

        let len = encode_rsp(OP_ITEM_DEL, STATUS_DENY, &[], &mut buf).unwrap();
        assert_eq!(&buf[..len], &[b'K', b'S', 1, 22 | 0x80, STATUS_DENY, 0, 0]);
        assert_eq!(decode_rsp(OP_ITEM_DEL, &buf[..len]), Some((STATUS_DENY, &[][..])));
        // An answer to another op is not this op's answer.
        assert_eq!(decode_rsp(OP_ITEM_USE, &buf[..len]), None);
    }

    #[test]
    fn test_reject_malformed_answer_values() {
        assert_eq!(decode_put_value(&[1, 0, 0, 0]), None);
        assert_eq!(decode_put_value(&[1, 0, 0, 0, 2]), None);
        assert_eq!(decode_put_value(&[1, 0, 0, 0, 1, 0]), None);
        assert_eq!(decode_use_value(&[]), None);
        assert_eq!(decode_use_value(&[1]), None);
        assert_eq!(decode_use_value(&[0, 7]), None);
        assert_eq!(decode_use_value(&[1u8; USE_VALUE_MAX_LEN + 1]), None);
        let mut out = [0u8; USE_VALUE_MAX_LEN + 1];
        assert_eq!(encode_use_value(1, &[], &mut out), None);
        assert_eq!(encode_use_value(1, &[0u8; MAX_USE_LEN + 1], &mut out), None);
        assert_eq!(encode_use_value(0, &[1], &mut out), None);
        // A value longer than any answer's does not fit the frame.
        let mut buf = [0u8; RSP_MAX_LEN + 8];
        assert_eq!(encode_rsp(OP_ITEM_USE, STATUS_OK, &[0u8; MAX_VALUE_LEN + 1], &mut buf), None);
    }

    #[test]
    fn reject_truncation_and_mutation_matrix() {
        let mut buf = [0u8; ITEM_PUT_MAX_LEN];
        let len = encode_item_put(&sample(), &mut buf).unwrap();
        codec::testing::assert_reject_matrix(&buf[..len], 4, &|f| decode_item_put(f).is_some());
        codec::testing::assert_reject_matrix(&encode_item_use(5), 4, &|f| {
            decode_item_use(f).is_some()
        });
        codec::testing::assert_reject_matrix(&encode_item_del(5), 4, &|f| {
            decode_item_del(f).is_some()
        });
        let mut rsp = [0u8; RSP_MAX_LEN];
        let len = encode_rsp(OP_ITEM_PUT, STATUS_OK, &encode_put_value(1, true), &mut rsp).unwrap();
        codec::testing::assert_reject_matrix(&rsp[..len], 4, &|f| {
            decode_rsp(OP_ITEM_PUT, f).is_some()
        });
    }

    #[test]
    fn the_statuses_are_keystoreds_numbers() {
        assert_eq!(
            [
                STATUS_OK,
                STATUS_NOT_FOUND,
                STATUS_MALFORMED,
                STATUS_TOO_LARGE,
                STATUS_UNSUPPORTED,
                STATUS_DENY,
                STATUS_FULL,
                STATUS_UNAVAILABLE,
                STATUS_WRONG,
                STATUS_WAIT,
                STATUS_DAMAGED
            ],
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 13]
        );
    }
}
