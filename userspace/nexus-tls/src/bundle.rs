// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The trust bundle container (RFC-0129 §Trust bundle): `"NXTR" | version u8 | kind u8 | count u16`
//! little endian, then `count` records the kind defines. A bounded cursor; every read can refuse.

use crate::Reject;
use alloc::vec::Vec;

pub(crate) const MAGIC: &[u8; 4] = b"NXTR";
pub(crate) const VERSION: u8 = 1;
pub(crate) const KIND_ROOTS: u8 = 1;
pub(crate) const KIND_PINS: u8 = 2;
const HEADER_LEN: usize = 8;

/// A read cursor over untrusted bytes: never indexes past the end, never panics.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// Checks the header and returns the record count and a cursor at the first record.
    pub(crate) fn open(bytes: &'a [u8], kind: u8) -> Result<(u16, Self), Reject> {
        let header = bytes.get(..HEADER_LEN).ok_or(Reject::BadEncoding)?;
        if &header[..4] != MAGIC || header[4] != VERSION || header[5] != kind {
            return Err(Reject::BadEncoding);
        }
        let count = u16::from_le_bytes([header[6], header[7]]);
        Ok((count, Self { bytes, at: HEADER_LEN }))
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Reject> {
        let b = *self.bytes.get(self.at).ok_or(Reject::BadEncoding)?;
        self.at += 1;
        Ok(b)
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Reject> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }

    pub(crate) fn take(&mut self, len: usize) -> Result<&'a [u8], Reject> {
        let end = self.at.checked_add(len).ok_or(Reject::BadEncoding)?;
        let s = self.bytes.get(self.at..end).ok_or(Reject::BadEncoding)?;
        self.at = end;
        Ok(s)
    }

    /// Refuses trailing bytes after the last record.
    pub(crate) fn finish(self) -> Result<(), Reject> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(Reject::BadEncoding)
        }
    }
}

/// Writes the header; the records follow.
pub(crate) fn header(kind: u8, count: usize) -> Result<Vec<u8>, Reject> {
    let count = u16::try_from(count).map_err(|_| Reject::Oversize)?;
    let mut out = Vec::with_capacity(HEADER_LEN);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(kind);
    out.extend_from_slice(&count.to_le_bytes());
    Ok(out)
}
