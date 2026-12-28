// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The known WiFi networks on settingsd's wire (RFC-0136): its magic and version, ops of their own.
//! A page names a network as it sees it, by name and kind of security; it knows no id.
//!
//! A network's name is bytes, not text, and says where someone lives: nothing here formats one,
//! and the request that carries a passphrase has no `Debug`. No answer carries a secret; a record
//! names the vault's item (RFC-0138), which the vault gives to the drivers the item names.

use super::{MAGIC0, MAGIC1, VERSION};
use crate::codec::{self, Reader, Writer};

/// The setting that names the network the user wants: `auto`, or a known network's id.
pub const KEY_JOIN: &str = "net.wlan.join";
/// The setting that moves when a known network's record does; settingsd alone writes it.
pub const KEY_NETWORKS: &str = "net.wlan.networks";

/// Keep a network with its passphrase, and want it. Needs `net.configure`, like every op here
/// that changes something.
pub const OP_NET_SAVE: u8 = 5;
/// Want a known network.
pub const OP_NET_JOIN: u8 = 6;
/// Whether a known network is joined unasked.
pub const OP_NET_AUTO: u8 = 7;
/// Forget a network: the vault's item, then the record.
pub const OP_NET_FORGET: u8 = 8;
/// The known networks, whole. Needs `net.configure` or `net.station`.
pub const OP_NET_LIST: u8 = 9;
/// Forget the network whose secret is this item of the vault, as `OP_NET_FORGET` does; the item
/// alone when no network names it any more. The passwords page knows items, not networks.
pub const OP_NET_FORGET_ITEM: u8 = 10;

/// No known network has this name and kind of security.
pub const STATUS_NOT_KNOWN: u8 = super::STATUS_UNKNOWN_KEY;
/// The passphrase has a length or a character no passphrase has.
pub const STATUS_BAD_PASSPHRASE: u8 = super::STATUS_INVALID_VALUE;
/// As many networks are known as may be.
pub const STATUS_FULL: u8 = 6;
/// The vault, the entropy or the store did not answer: nothing changed.
pub const STATUS_UNAVAILABLE: u8 = 7;
/// A kind of security this version does not join.
pub const STATUS_UNSUPPORTED: u8 = 8;

/// Most networks known at once.
pub const KNOWN_MAX: usize = 32;
/// Longest name in bytes; a known network's name is never empty.
pub const NAME_MAX: usize = 32;
/// Longest passphrase in bytes (64 = the key itself in hexadecimal digits).
pub const PASSPHRASE_MAX: usize = 64;

/// Length of the largest request.
pub const REQ_MAX_LEN: usize = 4 + 1 + 1 + NAME_MAX + 1 + PASSPHRASE_MAX;
/// Length of an answer to the four ops that change something.
pub const RSP_LEN: usize = 6;
/// Length of the largest `NET_LIST` answer.
pub const LIST_MAX_LEN: usize = 6 + KNOWN_MAX * (ENTRY_HEAD + 1 + NAME_MAX);
const ENTRY_HEAD: usize = 1 + 1 + 1 + 6 + 4;

const FLAG_AUTO: u8 = 1;
const FLAG_KEPT: u8 = 2;

/// Which network: its name and the number of its kind of security (RFC-0136: 1 open, 2 WPA2
/// passphrase, 3 SAE).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Which<'a> {
    /// The number of its kind of security, never 0.
    pub security: u8,
    /// 1..=[`NAME_MAX`] bytes.
    pub name: &'a [u8],
}

/// One request. Without `Debug`: `Save` carries a passphrase, the others a name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Request<'a> {
    /// `[S, T, 1, 5, security, name_len, name, pass_len, pass]`; an open network has no passphrase.
    Save(Which<'a>, &'a [u8]),
    /// `[S, T, 1, 6, security, name_len, name]`.
    Join(Which<'a>),
    /// `[S, T, 1, 7, security, name_len, name, auto]`.
    Auto(Which<'a>, bool),
    /// `[S, T, 1, 8, security, name_len, name]`.
    Forget(Which<'a>),
    /// `[S, T, 1, 9]`.
    List,
    /// `[S, T, 1, 10, item:u32le]`, never item 0.
    ForgetItem(u32),
}

/// One known network of a `NET_LIST` answer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    /// What `net.wlan.join` names it by.
    pub id: u8,
    /// Its name and kind of security.
    pub which: Which<'a>,
    /// It is joined unasked when it is in reach.
    pub auto: bool,
    /// It is on the disk; false = known until the next start.
    pub kept: bool,
    /// The station's address in this network.
    pub address: [u8; 6],
    /// The vault's item, 0 = none.
    pub item: u32,
}

/// True for the ops of this module.
#[must_use]
pub const fn is_op(op: u8) -> bool {
    matches!(op, OP_NET_SAVE..=OP_NET_FORGET_ITEM)
}

impl Request<'_> {
    /// The request's op.
    #[must_use]
    pub const fn op(&self) -> u8 {
        match self {
            Self::Save(..) => OP_NET_SAVE,
            Self::Join(_) => OP_NET_JOIN,
            Self::Auto(..) => OP_NET_AUTO,
            Self::Forget(_) => OP_NET_FORGET,
            Self::List => OP_NET_LIST,
            Self::ForgetItem(_) => OP_NET_FORGET_ITEM,
        }
    }

    /// Encodes the request; `None` for a field out of its bound or a buffer too short
    /// ([`REQ_MAX_LEN`] always fits).
    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        let mut w = Writer::new(out);
        codec::put_hdr(&mut w, MAGIC0, MAGIC1, VERSION, self.op())?;
        match self {
            Self::Save(which, passphrase) => {
                which.put(&mut w)?;
                w.put_len8_bytes(passphrase, 0, PASSPHRASE_MAX)?;
            }
            Self::Join(which) | Self::Forget(which) => which.put(&mut w)?,
            Self::Auto(which, auto) => {
                which.put(&mut w)?;
                w.put_u8(u8::from(*auto))?;
            }
            Self::List => {}
            Self::ForgetItem(0) => return None,
            Self::ForgetItem(item) => w.put_u32le(*item)?,
        }
        Some(w.pos())
    }
}

/// Decodes a request; fail-closed and exact-length. Its fields borrow the frame.
pub fn decode_request(frame: &[u8]) -> Option<Request<'_>> {
    let op = codec::request_op(frame, MAGIC0, MAGIC1, VERSION)?;
    let mut r = Reader::new(frame);
    codec::check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, op)?;
    let request = match op {
        OP_NET_SAVE => {
            let which = Which::take(&mut r)?;
            Request::Save(which, r.take_len8_bytes(0, PASSPHRASE_MAX)?)
        }
        OP_NET_JOIN => Request::Join(Which::take(&mut r)?),
        OP_NET_AUTO => {
            let which = Which::take(&mut r)?;
            Request::Auto(which, take_bool(&mut r)?)
        }
        OP_NET_FORGET => Request::Forget(Which::take(&mut r)?),
        OP_NET_LIST => Request::List,
        OP_NET_FORGET_ITEM => Request::ForgetItem(r.take_u32le().filter(|item| *item != 0)?),
        _ => return None,
    };
    r.finish_exact()?;
    Some(request)
}

/// The answer to an op that changes something: `[S, T, 1, op|0x80, status, kept]`. `kept` is false
/// when the network is known until the next start only (the vault's `persisted`).
#[must_use]
pub fn encode_rsp(op: u8, status: u8, kept: bool) -> [u8; RSP_LEN] {
    [MAGIC0, MAGIC1, VERSION, op | 0x80, status, u8::from(kept)]
}

/// Decodes an answer to `op` to `(status, kept)`.
pub fn decode_rsp(op: u8, frame: &[u8]) -> Option<(u8, bool)> {
    let mut r = Reader::new(frame);
    codec::check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, op | 0x80)?;
    let status = r.take_u8()?;
    let kept = take_bool(&mut r)?;
    r.finish_exact()?;
    Some((status, kept))
}

/// The `NET_LIST` answer: `[S, T, 1, 9|0x80, status, n, entry * n]`, an entry
/// `id, security, flags (1 auto, 2 kept), address[6], item:u32le, name_len, name`. `None` for more
/// than [`KNOWN_MAX`] entries, a field out of its bound, or a buffer too short ([`LIST_MAX_LEN`]
/// always fits).
pub fn encode_list<'a>(
    status: u8,
    entries: impl ExactSizeIterator<Item = Entry<'a>>,
    out: &mut [u8],
) -> Option<usize> {
    let count = u8::try_from(entries.len()).ok().filter(|n| usize::from(*n) <= KNOWN_MAX)?;
    let mut w = Writer::new(out);
    codec::put_hdr(&mut w, MAGIC0, MAGIC1, VERSION, OP_NET_LIST | 0x80)?;
    w.put_u8(status)?;
    w.put_u8(count)?;
    for entry in entries {
        w.put_u8(entry.id)?;
        w.put_nz_u8(entry.which.security)?;
        let flags = if entry.auto { FLAG_AUTO } else { 0 } | if entry.kept { FLAG_KEPT } else { 0 };
        w.put_u8(flags)?;
        w.put_bytes(&entry.address)?;
        w.put_u32le(entry.item)?;
        w.put_len8_bytes(entry.which.name, 1, NAME_MAX)?;
    }
    Some(w.pos())
}

/// Decodes a `NET_LIST` answer: its status, and `each` called for every entry. `None` when the
/// frame is not one; `each` may have seen entries by then, so its caller drops them.
pub fn decode_list<'a>(frame: &'a [u8], mut each: impl FnMut(Entry<'a>)) -> Option<u8> {
    let mut r = Reader::new(frame);
    codec::check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, OP_NET_LIST | 0x80)?;
    let status = r.take_u8()?;
    let count = r.take_u8()?;
    if usize::from(count) > KNOWN_MAX {
        return None;
    }
    for _ in 0..count {
        let id = r.take_u8()?;
        let security = r.take_nz_u8()?;
        let flags = r.take_u8()?;
        if flags & !(FLAG_AUTO | FLAG_KEPT) != 0 {
            return None;
        }
        let address = r.take_bytes(6)?.try_into().ok()?;
        let item = r.take_u32le()?;
        let name = r.take_len8_bytes(1, NAME_MAX)?;
        each(Entry {
            id,
            which: Which { security, name },
            auto: flags & FLAG_AUTO != 0,
            kept: flags & FLAG_KEPT != 0,
            address,
            item,
        });
    }
    r.finish_exact()?;
    Some(status)
}

impl<'a> Which<'a> {
    fn put(&self, w: &mut Writer<'_>) -> Option<()> {
        w.put_nz_u8(self.security)?;
        w.put_len8_bytes(self.name, 1, NAME_MAX)
    }

    fn take(r: &mut Reader<'a>) -> Option<Self> {
        Some(Self { security: r.take_nz_u8()?, name: r.take_len8_bytes(1, NAME_MAX)? })
    }
}

fn take_bool(r: &mut Reader<'_>) -> Option<bool> {
    match r.take_u8()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::testing::assert_reject_matrix;

    const HOME: Which<'static> = Which { security: 2, name: b"test-net" };

    fn through(request: Request<'_>) -> bool {
        let mut buf = [0u8; REQ_MAX_LEN];
        let len = request.encode(&mut buf).unwrap();
        assert_reject_matrix(&buf[..len], 4, &|frame| decode_request(frame).is_some());
        decode_request(&buf[..len]) == Some(request)
    }

    #[test]
    fn every_request_comes_back_as_it_went() {
        assert!(through(Request::Save(HOME, b"made up phrase")));
        assert!(through(Request::Save(Which { security: 1, name: &[0xff; NAME_MAX] }, b"")));
        assert!(through(Request::Join(HOME)));
        assert!(through(Request::Auto(HOME, true)));
        assert!(through(Request::Forget(HOME)));
        assert!(through(Request::List));
        assert!(through(Request::ForgetItem(7)));
        assert!(Request::ForgetItem(0).encode(&mut [0u8; REQ_MAX_LEN]).is_none());
        assert!(decode_request(b"ST\x01\x0a\0\0\0\0").is_none(), "0 = no item");
    }

    #[test]
    fn the_bytes_of_a_save_are_the_contract() {
        let mut buf = [0u8; REQ_MAX_LEN];
        let which = Which { security: 2, name: b"ab" };
        let len = Request::Save(which, b"12345678").encode(&mut buf).unwrap();
        assert_eq!(&buf[..len], b"ST\x01\x05\x02\x02ab\x0812345678");
    }

    #[test]
    fn test_reject_fields_out_of_their_bounds() {
        let mut buf = [0u8; 256];
        let long = Which { security: 2, name: &[b'a'; NAME_MAX + 1] };
        assert!(Request::Join(long).encode(&mut buf).is_none());
        assert!(Request::Join(Which { security: 2, name: b"" }).encode(&mut buf).is_none());
        assert!(Request::Join(Which { security: 0, name: b"a" }).encode(&mut buf).is_none());
        assert!(Request::Save(HOME, &[b'a'; PASSPHRASE_MAX + 1]).encode(&mut buf).is_none());
        assert!(decode_request(b"ST\x01\x07\x02\x01a\x02").is_none(), "auto is 0 or 1");
        assert!(decode_request(b"ST\x01\x01\x01a").is_none(), "a GET is not one of these");
    }

    #[test]
    fn an_answer_says_its_status_and_whether_it_is_kept() {
        let rsp = encode_rsp(OP_NET_SAVE, super::super::STATUS_OK, true);
        assert_eq!(decode_rsp(OP_NET_SAVE, &rsp), Some((super::super::STATUS_OK, true)));
        assert_eq!(decode_rsp(OP_NET_JOIN, &rsp), None);
        assert_reject_matrix(&rsp, 4, &|frame| decode_rsp(OP_NET_SAVE, frame).is_some());
    }

    #[test]
    fn a_full_list_fits_its_bound_and_comes_back() {
        let entry = |id: usize| Entry {
            id: id as u8,
            which: Which { security: 2, name: &[b'n'; NAME_MAX] },
            auto: id % 2 == 0,
            kept: id % 3 == 0,
            address: [2, 0, 0, 0, 0, id as u8],
            item: id as u32 * 7,
        };
        let mut buf = [0u8; LIST_MAX_LEN];
        let len = encode_list(0, (0..KNOWN_MAX).map(entry), &mut buf).unwrap();
        assert_eq!(len, LIST_MAX_LEN);
        let mut seen = 0;
        let status = decode_list(&buf[..len], |got| {
            assert!(got == entry(seen));
            seen += 1;
        });
        assert_eq!((status, seen), (Some(0), KNOWN_MAX));
        assert!(encode_list(0, (0..KNOWN_MAX + 1).map(entry), &mut [0u8; 4096]).is_none());
        let short = encode_list(0, (1..2).map(entry), &mut buf).unwrap();
        assert_reject_matrix(&buf[..short], 4, &|frame| decode_list(frame, |_| {}).is_some());
    }
}
