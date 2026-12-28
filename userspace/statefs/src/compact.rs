// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: StateFS bounded compaction (TASK-0026) on container v3
//! (RFC-0139). The snapshot — `CHECKPOINT` plus one Put per live key in key
//! order — is framed into the INACTIVE region and synced; then the
//! superblock pair is written far copy first. A crash at any point leaves
//! either the old journal or the new snapshot fully described by a valid
//! superblock copy, never a hybrid. The same cycle formats a blank device,
//! migrates a legacy store and rotates away from damage. Replay after
//! compaction scans only the live region (reopen cost is proportional to
//! the live journal, not lifetime writes).
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: Unit tests below + tests/crash_injection.rs (threshold,
//! migration, incremental-replay op-count, every write prefix) +
//! tests/damage/ (tests 17, 23, 24, 26)

use alloc::vec;

use storage::BlockDevice;

use crate::frame::{self, BlockHeader, BLOCK_HEADER_LEN};
use crate::journal_v2::{checked_record_len, JournalOpCode};
use crate::legacy::legacy_region_geometry;
use crate::mount::StoreLayout;
use crate::repair::{feed_record, write_snapshot};
use crate::superblock::{PairWriteError, Superblock};
use crate::{JournalEngine, StatefsError, RECORD_HEADER_SIZE};

/// Transaction ids reserved per superblock write.
pub const DEFAULT_TXN_RESERVE: u64 = 65536;
const _: () = assert!(DEFAULT_TXN_RESERVE >= 1024);

/// Compaction thresholds and work bounds. All bounds are hard caps.
#[derive(Debug, Clone, Copy)]
pub struct CompactionConfig {
    /// Never compact below this journal size (bytes).
    pub min_journal_bytes: usize,
    /// Compact when `journal_bytes >= live_bytes * ratio` (garbage ratio).
    pub ratio: u32,
    /// Hard cap on snapshot entries written in one cycle; a store larger
    /// than this defers compaction (loudly, via `compact_now` error).
    pub max_entries_per_cycle: usize,
    /// Transaction ids reserved by every superblock write (RFC-0139): ids
    /// are handed out only below the limit both copies carry.
    pub txn_reserve: u64,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            min_journal_bytes: 8192,
            ratio: 2,
            max_entries_per_cycle: 8192,
            txn_reserve: DEFAULT_TXN_RESERVE,
        }
    }
}

/// Observable per-cycle compaction work (bounded by live state + config,
/// never by lifetime writes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionStats {
    /// Generation of the journal written by this cycle.
    pub generation: u32,
    /// Live entries snapshotted.
    pub entries: usize,
    /// Snapshot stream bytes written (checkpoint record + Put records).
    pub bytes_written: usize,
    /// Device blocks written this cycle (snapshot + both superblocks).
    pub blocks_written: usize,
}

/// Fill `buf` with region block `index` of the framed snapshot `stream`.
/// `boundary` is the caller's cursor over the record boundaries (start 0).
fn frame_block(
    stream: &[u8],
    payload: usize,
    generation: u32,
    index: usize,
    boundary: &mut usize,
    buf: &mut [u8],
) -> Result<(), StatefsError> {
    let start = index.saturating_mul(payload);
    while *boundary < start {
        let rest = stream.get(*boundary..).unwrap_or(&[]);
        *boundary += checked_record_len(rest).ok_or(StatefsError::IoError)?;
    }
    let end = core::cmp::min(start.saturating_add(payload), stream.len());
    if start > end || buf.len() < BLOCK_HEADER_LEN + (end - start) {
        return Err(StatefsError::IoError);
    }
    buf.fill(0);
    let header = BlockHeader {
        generation,
        index: u32::try_from(index).map_err(|_| StatefsError::IoError)?,
        first_rec: frame::first_rec_for(start, payload, *boundary),
    };
    header.encode_into(buf);
    buf[BLOCK_HEADER_LEN..BLOCK_HEADER_LEN + (end - start)].copy_from_slice(&stream[start..end]);
    Ok(())
}

impl<B: BlockDevice> JournalEngine<B> {
    /// Serialized size of the live state as a fresh snapshot journal.
    fn live_bytes(&self) -> usize {
        let mut total = RECORD_HEADER_SIZE + 8; // checkpoint record
        for (key, value) in &self.kv {
            total += RECORD_HEADER_SIZE + key.len() + value.len();
        }
        total
    }

    /// Compact if the configured threshold is reached and a cycle is
    /// currently possible (no open transactions, entry cap, geometry).
    /// `Ok(None)` = nothing to do or deferred; never an error for deferral.
    /// A cycle that failed is retried only after the journal grew by
    /// another `min_journal_bytes`.
    pub fn maybe_compact(&mut self) -> Result<Option<CompactionStats>, StatefsError> {
        let cfg = self.compaction;
        if self.frozen
            || self.write_pos < cfg.min_journal_bytes
            || self.write_pos < self.compact_retry_at
        {
            return Ok(None);
        }
        let live = self.live_bytes();
        if (self.write_pos as u64) < (live as u64).saturating_mul(cfg.ratio as u64) {
            return Ok(None);
        }
        if !self.txns.is_empty() || self.kv.len() > cfg.max_entries_per_cycle {
            return Ok(None); // deferred, retried on a later cycle
        }
        if self.compaction_target().is_err() {
            return Ok(None); // geometry does not allow a crash-safe cycle
        }
        match self.compact_now() {
            Ok(stats) => Ok(Some(stats)),
            Err(err) => {
                self.compact_retry_at = self.write_pos.saturating_add(cfg.min_journal_bytes);
                Err(err)
            }
        }
    }

    /// Pick the target region for the next snapshot: `(first block,
    /// active index)`. For a legacy store the target must not overlap the
    /// live legacy extent, and block n-1 must lie outside it — nothing of
    /// the old store is overwritten before a v3 superblock is durable.
    /// Errors (`IoError`): the device cannot hold container v3, or the
    /// legacy journal leaves no such region.
    fn compaction_target(&self) -> Result<(u64, u8), StatefsError> {
        let geometry = self.geometry.ok_or(StatefsError::IoError)?;
        let used = self.write_pos.div_ceil(geometry.block_size) as u64;
        match self.layout {
            StoreLayout::V3 => {
                let active = self.sb.map(|sb| sb.active).ok_or(StatefsError::IoError)?;
                let target = 1 - active.min(1);
                Ok((geometry.region_first(target), target))
            }
            StoreLayout::Blank => Ok((geometry.a_first, 0)),
            StoreLayout::LegacyV1 => {
                // Live extent: blocks [0, used).
                if used > geometry.b_first {
                    return Err(StatefsError::IoError);
                }
                Ok((geometry.b_first, 1))
            }
            StoreLayout::LegacyV2 => {
                let (_, a_old, b_old) = legacy_region_geometry(self.device.block_count())
                    .ok_or(StatefsError::IoError)?;
                if self.region_first_block == a_old {
                    // Live extent: [1, 1 + used).
                    if a_old.saturating_add(used) > geometry.b_first {
                        return Err(StatefsError::IoError);
                    }
                    Ok((geometry.b_first, 1))
                } else {
                    // Live extent: [b_old, b_old + used); the new region A
                    // ends at or before b_old.
                    if b_old.saturating_add(used) > geometry.far_block {
                        return Err(StatefsError::IoError);
                    }
                    Ok((geometry.a_first, 0))
                }
            }
        }
    }

    /// Run one bounded compaction cycle: frame `CHECKPOINT{gen+1, n}` plus
    /// one Put per live key into the inactive region, sync, then write the
    /// superblock pair (far, sync, near, sync).
    ///
    /// Work this cycle is O(live entries + snapshot blocks), hard-capped by
    /// `max_entries_per_cycle` and the region size — never proportional to
    /// lifetime writes. Errors (`IoError`): open transactions (commit or
    /// abort them first), entry cap exceeded, snapshot does not fit, the
    /// engine is frozen, or device I/O failed.
    pub fn compact_now(&mut self) -> Result<CompactionStats, StatefsError> {
        if self.frozen || !self.txns.is_empty() {
            // Open txns live in the CURRENT region's byte order; rotating
            // now would orphan their PREPARE/PAYLOAD records.
            return Err(StatefsError::IoError);
        }
        let entries = self.kv.len();
        if entries > self.compaction.max_entries_per_cycle {
            return Err(StatefsError::IoError);
        }
        let entries_u32 = u32::try_from(entries).map_err(|_| StatefsError::IoError)?;
        let (target_first, target_active) = self.compaction_target()?;
        let geometry = self.geometry.ok_or(StatefsError::IoError)?;
        let p = geometry.payload;
        let new_gen = self.generation.checked_add(1).ok_or(StatefsError::IoError)?;

        // Serialize the snapshot stream into the engine's persistent
        // scratch: its capacity survives across cycles, and it stays valid
        // after the flip so `verify_last_compaction` can check the device
        // readback against exactly what this cycle intended to write.
        let mut snapshot = core::mem::take(&mut self.compact_scratch);
        snapshot.clear();
        let mut crc = crate::Crc32c::new();
        let mut fed = 0usize;
        write_snapshot(new_gen, entries_u32, self.kv.iter(), &mut snapshot, |buf| {
            feed_record(&mut crc, &buf[fed..]);
            fed = buf.len();
        });
        self.compact_scratch = snapshot;
        let len = self.compact_scratch.len();
        let len_u32 = u32::try_from(len).map_err(|_| StatefsError::IoError)?;
        if len > geometry.region_stream_bytes() {
            return Err(StatefsError::IoError);
        }
        let snap_blocks = len.div_ceil(p);
        let snapshot_crc = crc.finish();

        // Phase 1: the framed snapshot into the inactive region (the old
        // journal and both superblock copies stay as they are).
        let mut buf = core::mem::take(&mut self.block_scratch);
        buf.clear();
        buf.resize(geometry.block_size, 0);
        let mut boundary = 0usize;
        for i in 0..snap_blocks {
            frame_block(&self.compact_scratch, p, new_gen, i, &mut boundary, &mut buf)?;
            self.device
                .write_block(target_first.saturating_add(i as u64), &buf)
                .map_err(|_| StatefsError::IoError)?;
        }
        self.block_scratch = buf;
        // No block of the new generation may lie behind the snapshot (a
        // crashed earlier attempt of this generation).
        let (clear_to, shield) =
            self.scrub_region(target_first, new_gen, snap_blocks as u64, 0, None)?;
        self.device.sync().map_err(|_| StatefsError::IoError)?;

        // Phase 2: the pair, far copy first. Until the far copy is durable
        // a crash replays the old journal; after it, the new snapshot.
        let reserve = core::cmp::max(self.compaction.txn_reserve, 1);
        let sb = Superblock {
            active: target_active,
            generation: new_gen,
            entries: entries_u32,
            snapshot_bytes: len_u32,
            snapshot_crc,
            txn_floor: self.next_txn,
            txn_limit: self.next_txn.saturating_add(reserve),
            sb_seq: 0,
        };
        let previous = self.sb;
        if self.write_sb(sb) == Err(PairWriteError::Far) {
            // What the far block holds is unknown, so is the generation a
            // restart would mount: no mutation until a reopen has read it.
            self.sb = previous;
            self.frozen = true;
            return Err(StatefsError::IoError);
        }
        // A failed near write leaves the pair marked for repair; the far
        // copy already selects the new region.

        self.layout = StoreLayout::V3;
        self.region_first_block = target_first;
        self.region_block_count = geometry.region_blocks;
        self.generation = new_gen;
        self.write_pos = len;
        self.snapshot_bytes = len;
        self.record_count = entries + 1;
        self.needs_rotation = false;
        self.scrub_clear_to = clear_to;
        self.scrub_shield = shield;
        self.compact_retry_at = 0;
        Ok(CompactionStats {
            generation: new_gen,
            entries,
            bytes_written: len,
            blocks_written: snap_blocks + 2,
        })
    }

    /// Bounded post-cycle verification for the service marker honesty rule
    /// (`statefsd: compaction done` is only emitted after this returns
    /// `true`). Re-reads BOTH superblock copies and the freshly written
    /// snapshot blocks and checks them byte-for-byte against this cycle's
    /// serialized snapshot (still held in the persistent scratch), the
    /// checkpoint boundary, and that no block of this generation lies
    /// behind the snapshot.
    ///
    /// Byte-equality with the serialization of the live map, plus replay
    /// determinism, proves exactly what a full `reopen()` would prove —
    /// WITHOUT materializing a second engine state. That matters in a service
    /// heap of fixed size: a reopen holds a second copy of the whole store.
    pub fn verify_last_compaction(&mut self, stats: &CompactionStats) -> bool {
        let (Some(geometry), Some(sb)) = (self.geometry, self.sb) else { return false };
        if self.layout != StoreLayout::V3
            || self.compact_scratch.len() != stats.bytes_written
            || self.generation != stats.generation
            || sb.generation != stats.generation
            || sb.entries as usize != stats.entries
            || sb.snapshot_bytes as usize != stats.bytes_written
            || Some(sb.snapshot_crc) != crate::repair::snapshot_crc(&self.compact_scratch)
        {
            return false;
        }
        // Checkpoint boundary: the snapshot must open with
        // `CHECKPOINT{gen, entries}` (cheap: one tiny record parse).
        match crate::journal_v2::parse_record(&self.compact_scratch) {
            Ok(Some((record, _)))
                if record.op == JournalOpCode::Checkpoint
                    && record.key.is_empty()
                    && record.value.len() == 8
                    && record.value[..4] == stats.generation.to_le_bytes()
                    && record.value[4..8] == (stats.entries as u32).to_le_bytes() => {}
            _ => return false,
        }

        let mut buf = core::mem::take(&mut self.block_scratch);
        buf.clear();
        buf.resize(geometry.block_size, 0);
        let mut expected = vec![0u8; geometry.block_size];

        // Both copies must hold this cycle's superblock.
        let mut ok = [0, geometry.far_block].iter().all(|&block| {
            self.device.read_block(block, &mut buf).is_ok() && Superblock::parse(&buf) == Some(sb)
        });

        let snap_blocks = stats.bytes_written.div_ceil(geometry.payload);
        let mut boundary = 0usize;
        for i in 0..snap_blocks {
            if !ok {
                break;
            }
            let block = self.region_first_block.saturating_add(i as u64);
            ok = frame_block(
                &self.compact_scratch,
                geometry.payload,
                stats.generation,
                i,
                &mut boundary,
                &mut expected,
            )
            .is_ok()
                && self.device.read_block(block, &mut buf).is_ok()
                && buf == expected;
        }
        // The block behind the snapshot is not one of this generation.
        if ok && (snap_blocks as u64) < geometry.region_blocks {
            let block = self.region_first_block.saturating_add(snap_blocks as u64);
            ok = self.device.read_block(block, &mut buf).is_ok()
                && !BlockHeader::parse(&buf).is_some_and(|h| h.generation >= stats.generation);
        }
        self.block_scratch = buf;
        ok
    }

    /// Replace the compaction thresholds/bounds.
    pub fn set_compaction_config(&mut self, config: CompactionConfig) {
        self.compaction = config;
    }

    /// Journal generation (0 = blank device or legacy v1 layout).
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Current live-journal size in stream bytes (the write head).
    pub fn journal_bytes(&self) -> usize {
        self.write_pos
    }

    /// Stream length of the active region's snapshot (0 before the first
    /// compaction of a legacy or blank device).
    pub fn snapshot_bytes(&self) -> usize {
        self.snapshot_bytes
    }

    /// Records scanned by the most recent replay (open/reopen). The
    /// incremental-replay contract: bounded by live state + appends since
    /// the last compaction, independent of lifetime writes.
    pub fn replayed_records(&self) -> usize {
        self.replayed_count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::NO_RECORD;
    use crate::journal_v2::encode_record;

    #[test]
    fn snapshot_blocks_name_their_first_record() {
        // Three records: 100, 500 and 400 bytes on the wire.
        let mut stream = encode_record(JournalOpCode::Put, "/state/t/a", &[1u8; 75]);
        stream.extend(encode_record(JournalOpCode::Put, "/state/t/b", &[2u8; 475]));
        stream.extend(encode_record(JournalOpCode::Put, "/state/t/c", &[3u8; 375]));
        assert_eq!(stream.len(), 1000);
        let mut boundary = 0usize;
        let mut buf = [0u8; 512];
        let mut firsts = Vec::new();
        for i in 0..stream.len().div_ceil(492) {
            frame_block(&stream, 492, 3, i, &mut boundary, &mut buf).expect("frame");
            let header = BlockHeader::parse(&buf).expect("header");
            assert_eq!((header.generation, header.index), (3, i as u32));
            firsts.push(header.first_rec);
        }
        // Block 0 opens with a record; the 500-byte record ends at stream
        // 600 = block 1 offset 108; the last record ends at 1000 = block 2
        // offset 16 (where the next record will start).
        assert_eq!(firsts, [0, 108, 16]);
        // A record that covers a whole block names no start in it.
        let big = encode_record(JournalOpCode::Put, "/state/t/big", &[9u8; 2000]);
        let mut boundary = 0usize;
        frame_block(&big, 492, 3, 1, &mut boundary, &mut buf).expect("frame");
        assert_eq!(BlockHeader::parse(&buf).expect("header").first_rec, NO_RECORD);
    }
}
