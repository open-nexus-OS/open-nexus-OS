// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The layouts that existed before container v3 (RFC-0139), READ
//! ONLY: v1 (records from block 0 over the whole device) and v2 (one `NXS2`
//! version-1 superblock in block 0, raw A/B regions, geometry `(n-1)/2`).
//! Layout detection for every layout lives here, and the replay loop of the
//! old layouts — moved verbatim, stop-at-first-bad included. Nothing is
//! appended to a legacy layout: the first mutation (and statefsd right after
//! the mount) compacts the store into a v3 region.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Internal (goes when the fleet has migrated)
//! TEST_COVERAGE: Unit tests below; tests/damage/ (tests 10, 11, 23, 24);
//! engine_tests.rs (legacy replay fixtures)

use alloc::vec;

use storage::BlockDevice;

use crate::frame::{BlockHeader, Geometry};
use crate::journal_v2::{self, JournalOpCode};
use crate::superblock::{self, SbCopy, Superblock, SUPERBLOCK_MAGIC};
use crate::{
    enc, JournalEngine, StatefsError, JOURNAL_MAGIC, MAX_REPLAY_RECORDS, RECORD_HEADER_SIZE,
};

const LEGACY_SUPERBLOCK_VERSION: u8 = 1;
/// magic(4) + version(1) + active(1) + reserved(2) + gen(4) + entries(4) + crc(4)
pub(crate) const LEGACY_SUPERBLOCK_LEN: usize = 20;

/// Parse the legacy (version 1) superblock from block-0 bytes:
/// `(active, generation, entries)`.
pub(crate) fn parse_legacy_superblock(block: &[u8]) -> Option<(u8, u32, u32)> {
    if block.len() < LEGACY_SUPERBLOCK_LEN || block[0..4] != SUPERBLOCK_MAGIC {
        return None;
    }
    if block[4] != LEGACY_SUPERBLOCK_VERSION || block[5] > 1 {
        return None;
    }
    let stored_crc = u32::from_le_bytes([block[16], block[17], block[18], block[19]]);
    if crate::crc32c(&block[..16]) != stored_crc {
        return None;
    }
    let generation = u32::from_le_bytes([block[8], block[9], block[10], block[11]]);
    let entries = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
    Some((block[5], generation, entries))
}

/// Region geometry of the legacy v2 layout: block 0 = superblock, then two
/// equal regions. Returns `(region_blocks, a_first, b_first)`.
pub(crate) fn legacy_region_geometry(block_count: u64) -> Option<(u64, u64, u64)> {
    let region_blocks = block_count.checked_sub(1)? / 2;
    if region_blocks == 0 {
        return None;
    }
    Some((region_blocks, 1, 1 + region_blocks))
}

/// The superblock copy that did not win.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OtherCopy {
    /// It holds the same superblock.
    Same,
    /// It is valid and older (crash residue): rewritten, not reported.
    Older,
    /// It is invalid or unreadable: rewritten and reported.
    Bad,
}

/// What a device holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Detected {
    /// Container v3, mounted from the copy `winner`.
    V3 {
        sb: Superblock,
        winner: SbCopy,
        other: OtherCopy,
    },
    LegacyV2 {
        active: u8,
        generation: u32,
    },
    LegacyV1,
    /// A fresh partition (zero-filled or garbage-filled): no store.
    Blank,
}

/// Detect the layout. Returns the layout and the probe block (a block that
/// answered: the superblock copy that won). `Corrupted` = a store was here
/// and its superblock is gone — never "an empty store". `IoError` = the
/// device does not answer.
pub(crate) fn detect<D: BlockDevice>(device: &D) -> Result<(Detected, u64), StatefsError> {
    let block_size = device.block_size();
    let block_count = device.block_count();
    if block_count == 0 || block_size == 0 {
        return Ok((Detected::Blank, 0));
    }
    let far = block_count - 1;
    let mut near_buf = vec![0u8; block_size];
    let mut far_buf = vec![0u8; block_size];
    let near_ok = read_twice(device, 0, &mut near_buf);
    let far_ok = far != 0 && read_twice(device, far, &mut far_buf);
    if !near_ok && !far_ok {
        return Err(StatefsError::IoError);
    }
    let legacy_v2 = if near_ok { parse_legacy_superblock(&near_buf) } else { None };
    let legacy_v1 = near_ok && near_buf.len() >= 4 && near_buf[..4] == JOURNAL_MAGIC.to_le_bytes();
    let geometry = Geometry::for_device(block_size, block_count);

    if let Some(geometry) = geometry {
        let primary = if near_ok { Superblock::parse(&near_buf) } else { None };
        let secondary = if far_ok { Superblock::parse(&far_buf) } else { None };
        let mut block = vec![0u8; block_size];
        for (sb, winner) in superblock::preference(primary, secondary).into_iter().flatten() {
            let probe = if winner == SbCopy::Primary { 0 } else { far };
            // The winner's region must not open with a block of another
            // generation. A far copy next to a still-legacy block 0 (an
            // interrupted migration) must show its own first block.
            let first = geometry.region_first(sb.active);
            let header = if device.read_block(first, &mut block).is_ok() {
                BlockHeader::parse(&block)
            } else {
                None
            };
            let own = header.is_some_and(|h| h.generation == sb.generation && h.index == 0);
            let other_generation = header.is_some_and(|h| h.generation != sb.generation);
            let beside_legacy = primary.is_none() && (legacy_v2.is_some() || legacy_v1);
            if other_generation || (beside_legacy && !own) {
                continue;
            }
            let other = match if winner == SbCopy::Primary { secondary } else { primary } {
                Some(copy) if copy == sb => OtherCopy::Same,
                // Older: a cut between the far and the near write, or a
                // migration that had not reached block 0 yet.
                Some(_) => OtherCopy::Older,
                None if beside_legacy => OtherCopy::Older,
                None => OtherCopy::Bad,
            };
            return Ok((Detected::V3 { sb, winner, other }, probe));
        }
        if primary.is_some() || (secondary.is_some() && legacy_v2.is_none() && !legacy_v1) {
            return Err(StatefsError::Corrupted);
        }
    }

    if !near_ok {
        // Block 0 is bad and no v3 copy answers for it.
        return Err(StatefsError::Corrupted);
    }
    if let Some((active, generation, _entries)) = legacy_v2 {
        if legacy_region_geometry(block_count).is_none() {
            return Err(StatefsError::Corrupted);
        }
        return Ok((Detected::LegacyV2 { active, generation }, 0));
    }
    if legacy_v1 {
        return Ok((Detected::LegacyV1, 0));
    }
    if near_buf.len() >= 4 && near_buf[..4] == SUPERBLOCK_MAGIC {
        return Err(StatefsError::Corrupted);
    }
    // Neither superblock: a region that still opens like a journal means
    // the store lost both its superblocks.
    let mut probes = [1u64, 0, 0];
    if let Some(g) = geometry {
        probes[1] = g.b_first;
    }
    if let Some((_, _, b_first)) = legacy_region_geometry(block_count) {
        probes[2] = b_first;
    }
    for &block_idx in probes.iter().filter(|&&b| b != 0 && b < block_count) {
        if device.read_block(block_idx, &mut far_buf).is_err() {
            continue;
        }
        let raw_checkpoint = far_buf.len() > 4
            && far_buf[..4] == JOURNAL_MAGIC.to_le_bytes()
            && far_buf[4] == JournalOpCode::Checkpoint as u8;
        if BlockHeader::parse(&far_buf).is_some() || raw_checkpoint {
            return Err(StatefsError::Corrupted);
        }
    }
    Ok((Detected::Blank, 0))
}

fn read_twice<D: BlockDevice>(device: &D, block: u64, buf: &mut [u8]) -> bool {
    device.read_block(block, buf).is_ok() || device.read_block(block, buf).is_ok()
}

impl<B: BlockDevice> JournalEngine<B> {
    /// Replay a legacy region (raw records, no block headers) into the
    /// in-memory map. The loop of the layouts before container v3, moved
    /// verbatim: it stops at the first bad record.
    pub(crate) fn replay_legacy(&mut self) -> Result<(), StatefsError> {
        let block_size = self.device.block_size();
        let block_count = self.region_block_count;

        // Stream journal replay to avoid large allocations in os-lite builds.
        let mut block_buf = vec![0u8; block_size];
        let mut buf = vec![0u8; block_size.saturating_mul(2)];
        let mut buf_len = 0usize;
        let mut file_pos = 0usize;
        let mut done = false;
        let mut replayer = journal_v2::Replayer::new();
        self.replay_enc_rejects = 0;

        for block_idx in 0..block_count {
            self.device
                .read_block(self.region_first_block + block_idx, &mut block_buf)
                .map_err(|_| StatefsError::IoError)?;

            if buf_len + block_size > buf.len() {
                buf.resize(buf_len + block_size, 0);
            }
            buf[buf_len..buf_len + block_size].copy_from_slice(&block_buf);
            buf_len += block_size;

            let mut pos = 0usize;
            while pos < buf_len && self.record_count < MAX_REPLAY_RECORDS {
                let remaining = buf_len - pos;
                if remaining < RECORD_HEADER_SIZE {
                    break;
                }
                // If we have magic but not enough bytes for a full record yet, wait for more data.
                if buf[pos..pos + 4] == JOURNAL_MAGIC.to_le_bytes() {
                    let key_len = u16::from_le_bytes([buf[pos + 5], buf[pos + 6]]) as usize;
                    let value_len = u32::from_le_bytes([
                        buf[pos + 7],
                        buf[pos + 8],
                        buf[pos + 9],
                        buf[pos + 10],
                    ]) as usize;
                    let total_len = RECORD_HEADER_SIZE + key_len + value_len;
                    if remaining < total_len {
                        break;
                    }
                }
                match journal_v2::parse_record(&buf[pos..buf_len]) {
                    Ok(Some((record, consumed))) => {
                        // TASK-0027: with the enc context present, sealed
                        // values are AEAD-verified BEFORE application — a
                        // tampered plain Put is skipped (counted), a
                        // tampered txn chunk poisons its whole transaction.
                        if crate::mount::enc_rejects(self.enc.as_ref(), &mut replayer, &record) {
                            self.replay_enc_rejects += 1;
                        } else {
                            replayer.apply(&mut self.kv, record);
                        }
                        pos += consumed;
                        file_pos = file_pos.saturating_add(consumed);
                        self.record_count += 1;
                    }
                    Ok(None) => {
                        // End of valid journal (magic mismatch or truncated tail).
                        done = true;
                        break;
                    }
                    Err(StatefsError::Corrupted) => {
                        // Stop at first corruption for safety.
                        done = true;
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }

            if pos > 0 {
                buf.copy_within(pos..buf_len, 0);
                buf_len -= pos;
            }
            if done {
                break;
            }
        }

        if self.record_count >= MAX_REPLAY_RECORDS {
            return Err(StatefsError::ReplayLimitExceeded);
        }

        // Prepared-without-commit tails are discarded here; discarded txn
        // ids stay burned (never reused).
        let outcome = replayer.finish();
        self.next_txn = core::cmp::max(self.next_txn, outcome.next_txn);
        // Superblock generation is the SSOT; the checkpoint record inside
        // the region carries the same number (fsck cross-check).
        self.generation = core::cmp::max(self.generation, outcome.generation);
        self.replay_orphans = outcome.orphans;
        self.replayed_count = self.record_count;
        self.write_pos = file_pos;
        // TASK-0027 nonce safety: sealed values consumed ids from the txn
        // counter; re-seed it ABOVE every id any surviving sealed header
        // carries. Container v3 replaces this rule by the reservation in
        // its superblock; the migration writes the first one.
        let mut max_sealed = 0u64;
        for value in self.kv.values() {
            if let Some(id) = enc::sealed_txn_id(value) {
                max_sealed = core::cmp::max(max_sealed, id);
            }
        }
        self.next_txn = core::cmp::max(self.next_txn, max_sealed.saturating_add(1));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::MemBlockDevice;

    fn legacy_superblock(active: u8, generation: u32, entries: u32) -> [u8; 20] {
        let mut buf = [0u8; 20];
        buf[0..4].copy_from_slice(&SUPERBLOCK_MAGIC);
        buf[4] = LEGACY_SUPERBLOCK_VERSION;
        buf[5] = active;
        buf[8..12].copy_from_slice(&generation.to_le_bytes());
        buf[12..16].copy_from_slice(&entries.to_le_bytes());
        let crc = crate::crc32c(&buf[..16]);
        buf[16..20].copy_from_slice(&crc.to_le_bytes());
        buf
    }

    #[test]
    fn legacy_superblock_roundtrip_and_rejects() {
        let sb = legacy_superblock(1, 7, 42);
        assert_eq!(parse_legacy_superblock(&sb), Some((1, 7, 42)));
        let mut bad = sb;
        bad[8] ^= 0xFF;
        assert_eq!(parse_legacy_superblock(&bad), None);
        assert_eq!(parse_legacy_superblock(&legacy_superblock(2, 1, 0)), None);
        assert_eq!(parse_legacy_superblock(&JOURNAL_MAGIC.to_le_bytes()), None);
    }

    #[test]
    fn legacy_region_geometry_bounds() {
        assert_eq!(legacy_region_geometry(0), None);
        assert_eq!(legacy_region_geometry(2), None);
        assert_eq!(legacy_region_geometry(3), Some((1, 1, 2)));
        assert_eq!(legacy_region_geometry(64), Some((31, 1, 32)));
    }

    #[test]
    fn detects_blank_and_legacy() {
        let device = MemBlockDevice::new(512, 64);
        assert_eq!(detect(&device).expect("detect").0, Detected::Blank);

        // A garbage-filled fresh partition is blank too.
        let mut device = MemBlockDevice::new(512, 64);
        for idx in 0..64u64 {
            let fill = 0x5A ^ (idx as u8);
            device.raw_block_mut(idx).expect("block").fill(fill);
        }
        assert_eq!(detect(&device).expect("detect").0, Detected::Blank);

        let mut device = MemBlockDevice::new(512, 64);
        device.raw_block_mut(0).expect("block")[..20].copy_from_slice(&legacy_superblock(1, 3, 2));
        assert_eq!(
            detect(&device).expect("detect").0,
            Detected::LegacyV2 { active: 1, generation: 3 }
        );

        let mut device = MemBlockDevice::new(512, 64);
        device.raw_block_mut(0).expect("block")[..4].copy_from_slice(&JOURNAL_MAGIC.to_le_bytes());
        assert_eq!(detect(&device).expect("detect").0, Detected::LegacyV1);
    }

    #[test]
    fn test_reject_unparsable_superblock_is_not_blank() {
        let mut device = MemBlockDevice::new(512, 64);
        let mut sb = legacy_superblock(0, 3, 2);
        sb[9] ^= 0x01;
        device.raw_block_mut(0).expect("block")[..20].copy_from_slice(&sb);
        assert_eq!(detect(&device), Err(StatefsError::Corrupted));
    }

    #[test]
    fn test_reject_lost_superblocks_over_a_journal_is_not_blank() {
        // Both superblocks gone, region A still opens with a v3 block.
        let mut device = MemBlockDevice::new(512, 64);
        let header = BlockHeader { generation: 4, index: 0, first_rec: 0 };
        header.encode_into(device.raw_block_mut(1).expect("block"));
        assert_eq!(detect(&device), Err(StatefsError::Corrupted));
        // The same for a raw legacy checkpoint at the old region B.
        let mut device = MemBlockDevice::new(512, 65);
        let checkpoint = journal_v2::encode_checkpoint(2, 0);
        device.raw_block_mut(33).expect("block")[..checkpoint.len()].copy_from_slice(&checkpoint);
        assert_eq!(detect(&device), Err(StatefsError::Corrupted));
    }
}
