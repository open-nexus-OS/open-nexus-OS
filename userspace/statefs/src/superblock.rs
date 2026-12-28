// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: StateFS container v3 superblock (RFC-0139): `NXS2` version 2,
//! 48 bytes, the same content at the start of block 0 (near) and of block
//! n-1 (far). It names the active region, its generation, the snapshot's
//! extent and checksum, and the transaction-id reservation. The pair is
//! written in ONE order, always: far copy, sync, near copy, sync — so at
//! every instant at least one valid copy describes a complete region.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: Unit tests below; tests/damage/ (tests 9-12, 21),
//! tests/crash_injection.rs (every write prefix)

use storage::BlockDevice;

use crate::frame::Geometry;

/// Superblock magic, shared with the legacy (version 1) superblock.
pub(crate) const SUPERBLOCK_MAGIC: [u8; 4] = *b"NXS2";
/// Container v3 superblock version.
pub(crate) const SUPERBLOCK_VERSION: u8 = 2;
/// Container v3 superblock length in bytes.
pub const SUPERBLOCK_LEN: usize = 48;

/// Which copy of the pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SbCopy {
    /// Block 0.
    Primary,
    /// Block n-1.
    Secondary,
}

/// The decoded container v3 superblock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Superblock {
    /// Active region: 0 = A, 1 = B.
    pub active: u8,
    pub generation: u32,
    /// Live entries in the snapshot.
    pub entries: u32,
    /// Stream length of `CHECKPOINT` plus the snapshot Puts.
    pub snapshot_bytes: u32,
    /// crc32c of those stream bytes without each record's own trailing
    /// CRC (`repair::snapshot_crc`): a CRC over whole records would not
    /// depend on their content.
    pub snapshot_crc: u32,
    /// First transaction id unused when this superblock was written.
    pub txn_floor: u64,
    /// Every id handed out is below this.
    pub txn_limit: u64,
    /// Incremented on every rewrite of the pair.
    pub sb_seq: u32,
}

impl Superblock {
    /// Serialize into 48 bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; SUPERBLOCK_LEN] {
        let mut buf = [0u8; SUPERBLOCK_LEN];
        buf[0..4].copy_from_slice(&SUPERBLOCK_MAGIC);
        buf[4] = SUPERBLOCK_VERSION;
        buf[5] = self.active;
        buf[8..12].copy_from_slice(&self.generation.to_le_bytes());
        buf[12..16].copy_from_slice(&self.entries.to_le_bytes());
        buf[16..20].copy_from_slice(&self.snapshot_bytes.to_le_bytes());
        buf[20..24].copy_from_slice(&self.snapshot_crc.to_le_bytes());
        buf[24..32].copy_from_slice(&self.txn_floor.to_le_bytes());
        buf[32..40].copy_from_slice(&self.txn_limit.to_le_bytes());
        buf[40..44].copy_from_slice(&self.sb_seq.to_le_bytes());
        let crc = crate::crc32c(&buf[..44]);
        buf[44..48].copy_from_slice(&crc.to_le_bytes());
        buf
    }

    /// Parse from the start of a block. `None` = not a valid v3 superblock.
    #[must_use]
    pub fn parse(block: &[u8]) -> Option<Self> {
        let b = block.get(..SUPERBLOCK_LEN)?;
        if b[0..4] != SUPERBLOCK_MAGIC || b[4] != SUPERBLOCK_VERSION || b[5] > 1 {
            return None;
        }
        if b[6] != 0 || b[7] != 0 {
            return None;
        }
        if crate::crc32c(&b[..44]) != le32(&b[44..48]) {
            return None;
        }
        let sb = Self {
            active: b[5],
            generation: le32(&b[8..12]),
            entries: le32(&b[12..16]),
            snapshot_bytes: le32(&b[16..20]),
            snapshot_crc: le32(&b[20..24]),
            txn_floor: le64(&b[24..32]),
            txn_limit: le64(&b[32..40]),
            sb_seq: le32(&b[40..44]),
        };
        // A reservation that ends below its own floor is not one we wrote.
        if sb.txn_limit < sb.txn_floor {
            return None;
        }
        Some(sb)
    }

    /// True when `self` is preferred over `other`: the higher
    /// `(generation, sb_seq)` wins.
    #[must_use]
    pub fn newer_than(&self, other: &Self) -> bool {
        (self.generation, self.sb_seq) > (other.generation, other.sb_seq)
    }
}

/// The two copies in the order they are to be tried: the valid copy with
/// the higher `(generation, sb_seq)` first; equal -> block 0 first.
#[must_use]
pub(crate) fn preference(
    primary: Option<Superblock>,
    secondary: Option<Superblock>,
) -> [Option<(Superblock, SbCopy)>; 2] {
    let p = primary.map(|sb| (sb, SbCopy::Primary));
    let s = secondary.map(|sb| (sb, SbCopy::Secondary));
    match (primary, secondary) {
        (Some(a), Some(b)) if b.newer_than(&a) => [s, p],
        _ if p.is_some() => [p, s],
        _ => [s, None],
    }
}

/// Where a pair write stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PairWriteError {
    /// The far write or its sync failed: what the far block holds is unknown.
    Far,
    /// The far copy is durable; the near write or its sync failed.
    Near,
}

/// Write the pair: far copy (block n-1), sync, near copy (block 0), sync.
/// `scratch` is a one-block buffer.
pub(crate) fn write_pair<D: BlockDevice>(
    device: &mut D,
    geometry: &Geometry,
    sb: &Superblock,
    scratch: &mut [u8],
) -> Result<(), PairWriteError> {
    if scratch.len() < SUPERBLOCK_LEN {
        return Err(PairWriteError::Far);
    }
    scratch.fill(0);
    scratch[..SUPERBLOCK_LEN].copy_from_slice(&sb.encode());
    device.write_block(geometry.far_block, scratch).map_err(|_| PairWriteError::Far)?;
    device.sync().map_err(|_| PairWriteError::Far)?;
    device.write_block(0, scratch).map_err(|_| PairWriteError::Near)?;
    device.sync().map_err(|_| PairWriteError::Near)?;
    Ok(())
}

fn le32(b: &[u8]) -> u32 {
    let mut a = [0u8; 4];
    let n = core::cmp::min(4, b.len());
    a[..n].copy_from_slice(&b[..n]);
    u32::from_le_bytes(a)
}

fn le64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    let n = core::cmp::min(8, b.len());
    a[..n].copy_from_slice(&b[..n]);
    u64::from_le_bytes(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::{BlockError, MemBlockDevice};

    fn sample() -> Superblock {
        Superblock {
            active: 1,
            generation: 9,
            entries: 41,
            snapshot_bytes: 20_000,
            snapshot_crc: 0xDEAD_BEEF,
            txn_floor: 100,
            txn_limit: 65_636,
            sb_seq: 4,
        }
    }

    #[test]
    fn roundtrip() {
        assert_eq!(Superblock::parse(&sample().encode()), Some(sample()));
    }

    #[test]
    fn test_reject_superblock_damage() {
        for byte in 0..SUPERBLOCK_LEN {
            let mut b = sample().encode();
            b[byte] ^= 0x01;
            assert_eq!(Superblock::parse(&b), None, "byte {byte}");
        }
        assert_eq!(Superblock::parse(&sample().encode()[..47]), None);
        // The legacy version-1 superblock is not a v3 superblock.
        let mut v1 = sample().encode();
        v1[4] = 1;
        let crc = crate::crc32c(&v1[..44]);
        v1[44..48].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(Superblock::parse(&v1), None);
    }

    #[test]
    fn test_reject_limit_below_floor() {
        let sb = Superblock { txn_floor: 10, txn_limit: 9, ..sample() };
        assert_eq!(Superblock::parse(&sb.encode()), None);
    }

    #[test]
    fn preference_order() {
        let old = sample();
        let newer_seq = Superblock { sb_seq: 5, ..old };
        let newer_gen = Superblock { generation: 10, sb_seq: 0, ..old };
        // Equal: block 0 first.
        let [first, second] = preference(Some(old), Some(old));
        assert_eq!(first.map(|c| c.1), Some(SbCopy::Primary));
        assert_eq!(second.map(|c| c.1), Some(SbCopy::Secondary));
        // The far copy is newer (a crash between the far and the near write).
        let [first, second] = preference(Some(old), Some(newer_seq));
        assert_eq!(first, Some((newer_seq, SbCopy::Secondary)));
        assert_eq!(second, Some((old, SbCopy::Primary)));
        // Generation outranks the sequence number.
        let [first, _] = preference(Some(newer_seq), Some(newer_gen));
        assert_eq!(first, Some((newer_gen, SbCopy::Secondary)));
        // One copy gone.
        assert_eq!(preference(None, Some(old)), [Some((old, SbCopy::Secondary)), None]);
        assert_eq!(preference(Some(old), None), [Some((old, SbCopy::Primary)), None]);
        assert_eq!(preference(None, None), [None, None]);
    }

    /// Fails the n-th write (0-based) and records the order of operations.
    struct Flaky {
        inner: MemBlockDevice,
        fail_write: Option<usize>,
        writes: usize,
        ops: Vec<&'static str>,
    }

    impl BlockDevice for Flaky {
        fn block_size(&self) -> usize {
            self.inner.block_size()
        }
        fn block_count(&self) -> u64 {
            self.inner.block_count()
        }
        fn read_block(&self, idx: u64, buf: &mut [u8]) -> Result<(), BlockError> {
            self.inner.read_block(idx, buf)
        }
        fn write_block(&mut self, idx: u64, buf: &[u8]) -> Result<(), BlockError> {
            let n = self.writes;
            self.writes += 1;
            if self.fail_write == Some(n) {
                return Err(BlockError::IoError);
            }
            self.ops.push(if idx == 0 { "near" } else { "far" });
            self.inner.write_block(idx, buf)
        }
        fn sync(&mut self) -> Result<(), BlockError> {
            self.ops.push("sync");
            self.inner.sync()
        }
    }

    fn flaky(fail_write: Option<usize>) -> (Flaky, Geometry) {
        let geometry = Geometry::for_device(512, 16).expect("geometry");
        let inner = MemBlockDevice::new(512, 16);
        (Flaky { inner, fail_write, writes: 0, ops: Vec::new() }, geometry)
    }

    #[test]
    fn pair_is_written_far_first() {
        let (mut device, geometry) = flaky(None);
        let mut scratch = [0u8; 512];
        write_pair(&mut device, &geometry, &sample(), &mut scratch).expect("pair");
        assert_eq!(device.ops, ["far", "sync", "near", "sync"]);
        let mut block = [0u8; 512];
        device.read_block(0, &mut block).expect("read");
        assert_eq!(Superblock::parse(&block), Some(sample()));
        device.read_block(15, &mut block).expect("read");
        assert_eq!(Superblock::parse(&block), Some(sample()));
    }

    #[test]
    fn test_reject_pair_write_reports_the_stage() {
        let mut scratch = [0u8; 512];
        let (mut device, geometry) = flaky(Some(0));
        assert_eq!(
            write_pair(&mut device, &geometry, &sample(), &mut scratch),
            Err(PairWriteError::Far)
        );
        assert!(device.ops.is_empty(), "nothing after a failed far write");
        let (mut device, geometry) = flaky(Some(1));
        assert_eq!(
            write_pair(&mut device, &geometry, &sample(), &mut scratch),
            Err(PairWriteError::Near)
        );
        assert_eq!(device.ops, ["far", "sync"]);
    }
}
