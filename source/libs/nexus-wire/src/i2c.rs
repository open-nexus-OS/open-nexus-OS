// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! I2C wire protocol (RFC-0130 v1). `i2cd` owns every enabled I2C controller; a client names a
//! DEVICE by its tree path, never a bus number and an address, and reads or writes bytes at an
//! offset the device's access method interprets. There is no raw transfer op.
//! Request/reply on i2cd's server endpoint, correlated by a caller nonce.
//!
//! `READ`: `[I, C, ver, OP, nonce:u32le, len:u8, path…, offset:u16le, count:u16le]` →
//! `[I, C, ver, OP|0x80, status, nonce:u32le, count:u16le, bytes…]`.
//! `WRITE`: `[I, C, ver, OP, nonce:u32le, len:u8, path…, offset:u16le, count:u16le, bytes…]` →
//! `[I, C, ver, OP|0x80, status, nonce:u32le]`.

use crate::codec::{check_hdr, request_op, Reader, Writer};

/// First magic byte (`'I'`).
pub const MAGIC0: u8 = b'I';
/// Second magic byte (`'C'`).
pub const MAGIC1: u8 = b'C';
/// Protocol version.
pub const VERSION: u8 = 1;

/// Read `count` bytes at `offset` of the device.
pub const OP_READ: u8 = 1;
/// Write bytes at `offset` of the device.
pub const OP_WRITE: u8 = 2;

/// Done: a read's bytes follow.
pub const STATUS_OK: u8 = 0;
/// The frame does not parse or breaks a bound.
pub const STATUS_MALFORMED: u8 = 1;
/// The caller holds no `i2c.<class>` for the device's class (policyd, deny-by-default).
pub const STATUS_DENY: u8 = 2;
/// The path is not a device node of a bound controller.
pub const STATUS_NOT_FOUND: u8 = 3;
/// The address or a data byte was not acknowledged.
pub const STATUS_NAK: u8 = 4;
/// Arbitration loss, a bus stuck after recovery, or the transfer's deadline.
pub const STATUS_IO: u8 = 5;
/// The device is marked `read-only`: every write is refused, by everyone.
pub const STATUS_READ_ONLY: u8 = 6;

/// Longest device path a request may carry.
pub const PATH_MAX: usize = 96;
/// Most bytes one call reads or writes.
pub const COUNT_MAX: usize = 256;
/// The longest frame either way (header, nonce, path, offset, count, bytes).
pub const FRAME_MAX: usize = 4 + 4 + 1 + PATH_MAX + 2 + 2 + COUNT_MAX;

/// A decoded request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request<'a> {
    /// Read `count` bytes at `offset` of the device at `path`.
    Read {
        /// The caller's correlation nonce.
        nonce: u32,
        /// The device's tree path.
        path: &'a str,
        /// Where in the device (its access method interprets it).
        offset: u16,
        /// How many bytes (`1..=COUNT_MAX`).
        count: u16,
    },
    /// Write `bytes` at `offset` of the device at `path`.
    Write {
        /// The caller's correlation nonce.
        nonce: u32,
        /// The device's tree path.
        path: &'a str,
        /// Where in the device.
        offset: u16,
        /// The bytes (`1..=COUNT_MAX`).
        bytes: &'a [u8],
    },
}

impl Request<'_> {
    /// The caller's nonce.
    pub const fn nonce(&self) -> u32 {
        match self {
            Request::Read { nonce, .. } | Request::Write { nonce, .. } => *nonce,
        }
    }

    /// The device path.
    pub const fn path(&self) -> &str {
        match self {
            Request::Read { path, .. } | Request::Write { path, .. } => path,
        }
    }
}

/// The opcode of an i2cd v1 request frame (`None` = not ours).
pub fn decode_request_op(frame: &[u8]) -> Option<u8> {
    request_op(frame, MAGIC0, MAGIC1, VERSION)
}

/// Encode a `READ` request.
pub fn encode_read_req(
    out: &mut [u8],
    nonce: u32,
    path: &str,
    offset: u16,
    count: u16,
) -> Option<usize> {
    if count == 0 || usize::from(count) > COUNT_MAX {
        return None;
    }
    let mut w = Writer::new(out);
    w.put_bytes(&[MAGIC0, MAGIC1, VERSION, OP_READ])?;
    w.put_u32le(nonce)?;
    w.put_len8_str(path, 1, PATH_MAX)?;
    w.put_u16le(offset)?;
    w.put_u16le(count)?;
    Some(w.pos())
}

/// Encode a `WRITE` request.
pub fn encode_write_req(
    out: &mut [u8],
    nonce: u32,
    path: &str,
    offset: u16,
    bytes: &[u8],
) -> Option<usize> {
    if bytes.is_empty() || bytes.len() > COUNT_MAX {
        return None;
    }
    let mut w = Writer::new(out);
    w.put_bytes(&[MAGIC0, MAGIC1, VERSION, OP_WRITE])?;
    w.put_u32le(nonce)?;
    w.put_len8_str(path, 1, PATH_MAX)?;
    w.put_u16le(offset)?;
    w.put_u16le(bytes.len() as u16)?;
    w.put_bytes(bytes)?;
    Some(w.pos())
}

/// Decode a request of either op; every bound checked, trailing bytes refused.
pub fn decode_request(frame: &[u8]) -> Option<Request<'_>> {
    let op = decode_request_op(frame)?;
    let mut r = Reader::new(frame);
    check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, op)?;
    let nonce = r.take_u32le()?;
    let path = r.take_len8_str(1, PATH_MAX)?;
    let offset = r.take_u16le()?;
    let count = r.take_u16le()?;
    if count == 0 || usize::from(count) > COUNT_MAX {
        return None;
    }
    let request = match op {
        OP_READ => Request::Read { nonce, path, offset, count },
        OP_WRITE => {
            Request::Write { nonce, path, offset, bytes: r.take_bytes(usize::from(count))? }
        }
        _ => return None,
    };
    (r.pos() == frame.len()).then_some(request)
}

/// Encode a `READ` reply carrying `bytes` (empty unless `status` is OK).
pub fn encode_read_rsp(out: &mut [u8], status: u8, nonce: u32, bytes: &[u8]) -> Option<usize> {
    if bytes.len() > COUNT_MAX {
        return None;
    }
    let mut w = Writer::new(out);
    w.put_bytes(&[MAGIC0, MAGIC1, VERSION, OP_READ | 0x80, status])?;
    w.put_u32le(nonce)?;
    w.put_u16le(bytes.len() as u16)?;
    w.put_bytes(bytes)?;
    Some(w.pos())
}

/// Decode a `READ` reply → `(status, nonce, bytes)`.
pub fn decode_read_rsp(frame: &[u8]) -> Option<(u8, u32, &[u8])> {
    let mut r = Reader::new(frame);
    check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, OP_READ | 0x80)?;
    let status = r.take_u8()?;
    let nonce = r.take_u32le()?;
    let count = usize::from(r.take_u16le()?);
    if count > COUNT_MAX {
        return None;
    }
    let bytes = r.take_bytes(count)?;
    (r.pos() == frame.len()).then_some((status, nonce, bytes))
}

/// Encode the short reply of a `WRITE`, or of any refused request (`op` names it).
pub fn encode_status_rsp(out: &mut [u8], op: u8, status: u8, nonce: u32) -> Option<usize> {
    let mut w = Writer::new(out);
    w.put_bytes(&[MAGIC0, MAGIC1, VERSION, op | 0x80, status])?;
    w.put_u32le(nonce)?;
    Some(w.pos())
}

/// Decode a short reply of `op` → `(status, nonce)`.
pub fn decode_status_rsp(frame: &[u8], op: u8) -> Option<(u8, u32)> {
    let mut r = Reader::new(frame);
    check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, op | 0x80)?;
    let status = r.take_u8()?;
    let nonce = r.take_u32le()?;
    Some((status, nonce))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EEPROM: &str = "/soc/i2c@d4012000/eeprom@50";

    #[test]
    fn read_and_write_round_trip() {
        let mut buf = [0u8; FRAME_MAX];
        let n = encode_read_req(&mut buf, 7, EEPROM, 0, 256).unwrap();
        assert_eq!(
            decode_request(&buf[..n]),
            Some(Request::Read { nonce: 7, path: EEPROM, offset: 0, count: 256 })
        );
        let n = encode_write_req(&mut buf, 8, EEPROM, 0x10, &[1, 2, 3]).unwrap();
        assert_eq!(
            decode_request(&buf[..n]),
            Some(Request::Write { nonce: 8, path: EEPROM, offset: 0x10, bytes: &[1, 2, 3] })
        );
        let n = encode_read_rsp(&mut buf, STATUS_OK, 7, &[0xaa; 32]).unwrap();
        assert_eq!(decode_read_rsp(&buf[..n]), Some((STATUS_OK, 7, &[0xaa; 32][..])));
        let n = encode_status_rsp(&mut buf, OP_WRITE, STATUS_READ_ONLY, 8).unwrap();
        assert_eq!(decode_status_rsp(&buf[..n], OP_WRITE), Some((STATUS_READ_ONLY, 8)));
    }

    #[test]
    fn test_reject_i2c_frame_beyond_bounds() {
        let mut buf = [0u8; FRAME_MAX + 8];
        assert!(encode_read_req(&mut buf, 1, EEPROM, 0, 0).is_none());
        assert!(encode_read_req(&mut buf, 1, EEPROM, 0, 257).is_none());
        assert!(encode_write_req(&mut buf, 1, EEPROM, 0, &[0; 257]).is_none());
        assert!(encode_read_req(&mut buf, 1, "", 0, 1).is_none());
        let long = core::str::from_utf8(&[b'a'; PATH_MAX + 1]).unwrap();
        assert!(encode_read_req(&mut buf, 1, long, 0, 1).is_none());
        // A count field past the bound, a write shorter than its count, a trailing byte.
        let n = encode_read_req(&mut buf, 1, EEPROM, 0, 1).unwrap();
        let mut bad = buf;
        bad[n - 2..n].copy_from_slice(&300u16.to_le_bytes());
        assert!(decode_request(&bad[..n]).is_none());
        assert!(decode_request(&buf[..n + 1]).is_none(), "trailing byte");
        let n = encode_write_req(&mut buf, 1, EEPROM, 0, &[1, 2, 3]).unwrap();
        assert!(decode_request(&buf[..n - 1]).is_none(), "fewer bytes than the count");
        buf[0] = b'S';
        assert!(decode_request(&buf[..n]).is_none(), "foreign magic");
    }
}
