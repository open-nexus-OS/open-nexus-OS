// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the ONIE TLV container and its cells (see the crate header).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/onie.rs

/// The header's magic.
pub const MAGIC: &[u8; 8] = b"TlvInfo\0";
/// The only version defined.
pub const VERSION: u8 = 1;
/// Magic, version, the area's length.
pub const HEADER_BYTES: usize = 11;
/// The longest TLV area the format allows.
pub const MAX_AREA: usize = 2048;
/// The base MAC address (6 bytes).
pub const TYPE_MAC_BASE: u8 = 0x24;
/// The number of addresses from the base on (2 bytes, big-endian).
pub const TYPE_NUM_MACS: u8 = 0x2a;
/// The CRC-32 record, last in the area.
pub const TYPE_CRC: u8 = 0xfe;

/// A container that failed its check, by what failed — never by its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlvError {
    BadMagic,
    BadVersion,
    /// The header's length reaches past the bytes read, or past the format's maximum.
    LengthBeyondDevice,
    /// A record's length reaches past the area.
    RecordBeyondArea,
    /// No CRC record, or one that is not last or not 4 bytes.
    NoCrc,
    BadCrc,
    /// The `mac-address` record is missing.
    MacMissing,
    /// The `mac-address` record is not 6 bytes, or `num-macs` not 2.
    MacCellWrongLength,
    /// The base is zero or a multicast address, or the derived one leaves the device part.
    MacInvalid,
    /// The cell's index is not below `num-macs`.
    MacIndexBeyondCount,
}

/// A checked container: the bytes of its TLV area.
#[derive(Clone, Copy, Debug)]
pub struct Container<'a> {
    area: &'a [u8],
}

impl<'a> Container<'a> {
    /// Check `bytes` (what was read from the device, from offset 0) as a whole container.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, TlvError> {
        let header = bytes.get(..HEADER_BYTES).ok_or(TlvError::LengthBeyondDevice)?;
        if &header[..8] != MAGIC {
            return Err(TlvError::BadMagic);
        }
        if header[8] != VERSION {
            return Err(TlvError::BadVersion);
        }
        let len = usize::from(u16::from_be_bytes([header[9], header[10]]));
        if len > MAX_AREA {
            return Err(TlvError::LengthBeyondDevice);
        }
        let total = HEADER_BYTES + len;
        let whole = bytes.get(..total).ok_or(TlvError::LengthBeyondDevice)?;
        let area = &whole[HEADER_BYTES..];
        // Walk every record inside the area; the CRC record must be the last and 4 bytes.
        let mut at = 0;
        let mut crc_at = None;
        while at < area.len() {
            let (kind, value_len) = match (area.get(at), area.get(at + 1)) {
                (Some(k), Some(l)) => (*k, usize::from(*l)),
                _ => return Err(TlvError::RecordBeyondArea),
            };
            let end = at + 2 + value_len;
            if end > area.len() {
                return Err(TlvError::RecordBeyondArea);
            }
            if kind == TYPE_CRC {
                if value_len != 4 || end != area.len() {
                    return Err(TlvError::NoCrc);
                }
                crc_at = Some(at);
            }
            at = end;
        }
        let crc_at = crc_at.ok_or(TlvError::NoCrc)?;
        // The CRC covers the header and the area through the CRC record's type and length.
        let covered = &whole[..HEADER_BYTES + crc_at + 2];
        let stored = &area[crc_at + 2..crc_at + 6];
        let stored = u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]);
        if crc32(covered) != stored {
            return Err(TlvError::BadCrc);
        }
        Ok(Container { area })
    }

    /// The value of the first record of `kind`.
    pub fn get(&self, kind: u8) -> Option<&'a [u8]> {
        let mut at = 0;
        while at + 2 <= self.area.len() {
            let len = usize::from(self.area[at + 1]);
            let value = self.area.get(at + 2..at + 2 + len)?;
            if self.area[at] == kind {
                return Some(value);
            }
            at += 2 + len;
        }
        None
    }

    /// The `num-macs` cell (1 when the record is absent: the base alone).
    pub fn num_macs(&self) -> Result<u16, TlvError> {
        match self.get(TYPE_NUM_MACS) {
            None => Ok(1),
            Some([hi, lo]) => Ok(u16::from_be_bytes([*hi, *lo])),
            Some(_) => Err(TlvError::MacCellWrongLength),
        }
    }

    /// The `mac-address` cell with its index argument: the base plus `index`, which must be
    /// below `num-macs`; the base a unicast, non-zero address.
    pub fn mac_address(&self, index: u32) -> Result<[u8; 6], TlvError> {
        let base: [u8; 6] = self
            .get(TYPE_MAC_BASE)
            .ok_or(TlvError::MacMissing)?
            .try_into()
            .map_err(|_| TlvError::MacCellWrongLength)?;
        if index >= u32::from(self.num_macs()?) {
            return Err(TlvError::MacIndexBeyondCount);
        }
        if base == [0; 6] || base[0] & 1 != 0 {
            return Err(TlvError::MacInvalid);
        }
        let low = u32::from(base[3]) << 16 | u32::from(base[4]) << 8 | u32::from(base[5]);
        let sum =
            low.checked_add(index).filter(|s| *s <= 0x00ff_ffff).ok_or(TlvError::MacInvalid)?;
        let mut mac = base;
        mac[3] = (sum >> 16) as u8;
        mac[4] = (sum >> 8) as u8;
        mac[5] = sum as u8;
        Ok(mac)
    }
}

/// CRC-32 (IEEE 802.3, reflected, the container's checksum), bitwise: the container is at most
/// 2 KiB and read once per boot.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
