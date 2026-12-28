// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: StateFS container v3 block framing (RFC-0139). Every block of a
//! journal region carries a 20-byte header: the region's generation, the
//! block's index and the payload offset where the first record STARTS in the
//! block. The record stream of a region is the concatenation of the block
//! payloads; the records themselves are the unchanged RFC-0018 records.
//! This module is pure bytes and geometry: no device access.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: Unit tests below; tests/damage/ (768-case matrix)

/// Block header magic: b"NXJ3".
pub const BLOCK_MAGIC: [u8; 4] = *b"NXJ3";
/// Block header length in bytes.
pub const BLOCK_HEADER_LEN: usize = 20;
/// `first_rec` value of a block in which no record starts.
pub const NO_RECORD: u16 = 0xFFFF;
/// Smallest block size container v3 accepts.
pub const MIN_BLOCK_SIZE: usize = 64;
/// Largest block size container v3 accepts (`first_rec` is a u16).
pub const MAX_BLOCK_SIZE: usize = 32768;

/// A decoded block header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockHeader {
    pub generation: u32,
    /// 0-based index of the block within its region.
    pub index: u32,
    /// Payload offset where the first record starts; `NO_RECORD` = none.
    pub first_rec: u16,
}

impl BlockHeader {
    /// Write the header into the first 20 bytes of `block`.
    /// A shorter slice is left untouched (callers size blocks by geometry).
    pub fn encode_into(&self, block: &mut [u8]) {
        let Some(out) = block.get_mut(..BLOCK_HEADER_LEN) else { return };
        out[0..4].copy_from_slice(&BLOCK_MAGIC);
        out[4..8].copy_from_slice(&self.generation.to_le_bytes());
        out[8..12].copy_from_slice(&self.index.to_le_bytes());
        out[12..14].copy_from_slice(&self.first_rec.to_le_bytes());
        out[14..16].fill(0);
        let crc = crate::crc32c(&out[..16]);
        out[16..20].copy_from_slice(&crc.to_le_bytes());
    }

    /// Parse a header from the start of `block`. `None` = not a valid
    /// header (magic, reserved bytes, CRC, or a `first_rec` outside the
    /// block's payload).
    #[must_use]
    pub fn parse(block: &[u8]) -> Option<Self> {
        let head = block.get(..BLOCK_HEADER_LEN)?;
        if head[0..4] != BLOCK_MAGIC || head[14] != 0 || head[15] != 0 {
            return None;
        }
        let stored = u32::from_le_bytes([head[16], head[17], head[18], head[19]]);
        if crate::crc32c(&head[..16]) != stored {
            return None;
        }
        let first_rec = u16::from_le_bytes([head[12], head[13]]);
        let payload = block.len().saturating_sub(BLOCK_HEADER_LEN);
        if first_rec != NO_RECORD && usize::from(first_rec) >= payload {
            return None;
        }
        Some(Self {
            generation: u32::from_le_bytes([head[4], head[5], head[6], head[7]]),
            index: u32::from_le_bytes([head[8], head[9], head[10], head[11]]),
            first_rec,
        })
    }
}

/// What a block of a region is, for a scan of generation G at index i.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockClass {
    /// Valid header, generation == G, index == i. Carries `first_rec`.
    Live(u16),
    /// Valid header of another generation.
    Foreign,
    /// The 20 header bytes are zero.
    Blank,
    /// Anything else (the caller also maps "unreadable" here).
    Bad,
}

/// Classify block bytes for generation `generation` at region index `index`.
#[must_use]
pub fn classify(block: &[u8], generation: u32, index: u64) -> BlockClass {
    match BlockHeader::parse(block) {
        Some(h) if h.generation != generation => BlockClass::Foreign,
        Some(h) if u64::from(h.index) == index => BlockClass::Live(h.first_rec),
        Some(_) => BlockClass::Bad,
        None => match block.get(..BLOCK_HEADER_LEN) {
            Some(head) if head.iter().all(|&b| b == 0) => BlockClass::Blank,
            _ => BlockClass::Bad,
        },
    }
}

/// Container v3 geometry: block 0 = superblock primary, regions A and B,
/// block n-1 = superblock secondary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub block_size: usize,
    /// Payload bytes per region block (`block_size - 20`).
    pub payload: usize,
    /// Blocks per region.
    pub region_blocks: u64,
    pub a_first: u64,
    pub b_first: u64,
    /// The far superblock copy (block n-1).
    pub far_block: u64,
}

impl Geometry {
    /// Geometry for a device, `None` when it cannot hold container v3.
    #[must_use]
    pub fn for_device(block_size: usize, block_count: u64) -> Option<Self> {
        if !(MIN_BLOCK_SIZE..=MAX_BLOCK_SIZE).contains(&block_size) {
            return None;
        }
        let region_blocks = block_count.checked_sub(2)? / 2;
        if region_blocks == 0 || region_blocks > u64::from(u32::MAX) {
            return None;
        }
        Some(Self {
            block_size,
            payload: block_size - BLOCK_HEADER_LEN,
            region_blocks,
            a_first: 1,
            b_first: 1 + region_blocks,
            far_block: block_count - 1,
        })
    }

    /// First device block of region `active` (0 = A, anything else = B).
    #[must_use]
    pub fn region_first(&self, active: u8) -> u64 {
        if active == 0 {
            self.a_first
        } else {
            self.b_first
        }
    }

    /// Stream bytes one region can hold.
    #[must_use]
    pub fn region_stream_bytes(&self) -> usize {
        usize::try_from(self.region_blocks).unwrap_or(usize::MAX).saturating_mul(self.payload)
    }
}

/// The writer rule for `first_rec` of the block covering stream bytes
/// `[block_start, block_start + payload)`. `boundary` is the smallest record
/// boundary of the stream that is `>= block_start` (a record starts there,
/// or will).
#[must_use]
pub fn first_rec_for(block_start: usize, payload: usize, boundary: usize) -> u16 {
    match boundary.checked_sub(block_start) {
        Some(offset) if offset < payload => u16::try_from(offset).unwrap_or(NO_RECORD),
        _ => NO_RECORD,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(header: BlockHeader) -> [u8; 512] {
        let mut b = [0u8; 512];
        header.encode_into(&mut b);
        b
    }

    #[test]
    fn header_roundtrip() {
        let h = BlockHeader { generation: 7, index: 3, first_rec: 100 };
        assert_eq!(BlockHeader::parse(&block(h)), Some(h));
        let none = BlockHeader { generation: 1, index: 0, first_rec: NO_RECORD };
        assert_eq!(BlockHeader::parse(&block(none)), Some(none));
    }

    #[test]
    fn test_reject_header_damage() {
        let h = BlockHeader { generation: 7, index: 3, first_rec: 100 };
        for byte in 0..BLOCK_HEADER_LEN {
            let mut b = block(h);
            b[byte] ^= 0x01;
            assert_eq!(BlockHeader::parse(&b), None, "byte {byte}");
        }
        // A short slice is not a header.
        assert_eq!(BlockHeader::parse(&block(h)[..19]), None);
    }

    #[test]
    fn test_reject_first_rec_outside_payload() {
        // CRC-valid header whose first_rec points past the payload.
        let h = BlockHeader { generation: 1, index: 0, first_rec: 492 };
        assert_eq!(BlockHeader::parse(&block(h)), None);
        let last = BlockHeader { generation: 1, index: 0, first_rec: 491 };
        assert_eq!(BlockHeader::parse(&block(last)), Some(last));
    }

    #[test]
    fn classes() {
        let h = BlockHeader { generation: 5, index: 2, first_rec: 0 };
        let b = block(h);
        assert_eq!(classify(&b, 5, 2), BlockClass::Live(0));
        assert_eq!(classify(&b, 4, 2), BlockClass::Foreign);
        assert_eq!(classify(&b, 6, 9), BlockClass::Foreign);
        assert_eq!(classify(&b, 5, 3), BlockClass::Bad);
        assert_eq!(classify(&[0u8; 512], 5, 2), BlockClass::Blank);
        let mut payload_only = [0u8; 512];
        payload_only[40] = 1;
        assert_eq!(classify(&payload_only, 5, 2), BlockClass::Blank);
        assert_eq!(classify(&[0xA5u8; 512], 5, 2), BlockClass::Bad);
    }

    #[test]
    fn geometry_bounds() {
        assert_eq!(Geometry::for_device(512, 3), None);
        assert_eq!(Geometry::for_device(32, 64), None);
        assert_eq!(Geometry::for_device(65536, 64), None);
        let g = Geometry::for_device(512, 4).expect("geometry");
        assert_eq!((g.region_blocks, g.a_first, g.b_first, g.far_block), (1, 1, 2, 3));
        let g = Geometry::for_device(512, 256).expect("geometry");
        assert_eq!((g.region_blocks, g.a_first, g.b_first, g.far_block), (127, 1, 128, 255));
        assert_eq!(g.payload, 492);
        // Odd counts leave one block unused before the far copy.
        let g = Geometry::for_device(512, 65).expect("geometry");
        assert_eq!((g.region_blocks, g.b_first, g.far_block), (31, 32, 64));
    }

    #[test]
    fn first_rec_rule() {
        // A record starts at the block's first payload byte.
        assert_eq!(first_rec_for(984, 492, 984), 0);
        // A record from the previous block ends inside this one.
        assert_eq!(first_rec_for(984, 492, 1000), 16);
        // It ends on the block's last byte: the next start is the next block's.
        assert_eq!(first_rec_for(984, 492, 1476), NO_RECORD);
        // It covers the whole block.
        assert_eq!(first_rec_for(984, 492, 5000), NO_RECORD);
    }
}
