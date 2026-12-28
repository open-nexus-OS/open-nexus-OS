// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The mount routine of the StateFS engine (RFC-0139): detect the
//! layout, pick the superblock copy, replay the active region as a consumer
//! of the one walker (`scan::RegionScanner`), repair snapshot gaps from the
//! previous generation with proof, and say what was found (`MountReport`).
//! Damage inside a region never refuses the mount; a store whose both
//! superblocks are gone, or whose checkpoint contradicts its superblock, is
//! `Corrupted` and nothing is written.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: tests/damage/ (the matrix of RFC-0139), engine unit
//! tests in lib.rs

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use storage::BlockDevice;

use crate::frame::Geometry;
use crate::journal_v2::{JournalOpCode, JournalRecord, Replayer};
use crate::legacy::{self, Detected, OtherCopy};
use crate::repair::{self, LostInterval, LostIntervals, MAX_GAPS};
use crate::scan::{RegionScanner, ScanEvent};
use crate::superblock::{SbCopy, Superblock};
use crate::{enc, JournalEngine, StatefsError, MAX_REPLAY_RECORDS, RECORD_HEADER_SIZE};

/// What a device held when it was mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StoreLayout {
    /// No store: formatted as container v3 by the first mutation.
    #[default]
    Blank,
    /// Records from block 0 over the whole device.
    LegacyV1,
    /// One version-1 superblock, raw A/B regions.
    LegacyV2,
    /// Container v3 (RFC-0139).
    V3,
}

/// State of the superblock pair at the mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SuperblockState {
    #[default]
    Ok,
    /// Block 0 was invalid or unreadable; the mount used block n-1.
    PrimaryBad,
    /// Block n-1 was invalid or unreadable; the mount used block 0.
    SecondaryBad,
}

/// What the most recent mount found. Counts only, never a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MountReport {
    pub layout: StoreLayout,
    /// Blocks of the active region counted as lost.
    pub bad_blocks: usize,
    /// Runs of lost records.
    pub gaps: usize,
    /// Stream bytes inside those runs.
    pub lost_bytes: usize,
    /// Keys restored from the previous generation, with proof.
    pub repaired_keys: usize,
    /// No value can be missing or older because of what was found.
    pub exact: bool,
    pub superblock: SuperblockState,
    /// A record was cut at the head (crash residue, not damage).
    pub torn_tail: bool,
    /// A bad block was seen at or behind the head, or the journal ends
    /// inside its snapshot or behind a run the resync gave up on.
    pub tail_damage: bool,
    /// A resync gave up after too many non-Live blocks in a row, one of
    /// them bad (a run of blank blocks is an unused region).
    pub run_exceeded: bool,
    /// The next transaction id was set to the reserved limit.
    pub txn_jump: bool,
    /// `CHECKPOINT` records behind the region's first record (ignored).
    pub ignored_checkpoints: usize,
}

impl MountReport {
    /// True when the mount found damage (not a torn tail, not a layout
    /// that only needs migrating).
    #[must_use]
    pub fn damaged(&self) -> bool {
        self.region_damaged() || self.superblock != SuperblockState::Ok
    }

    /// True when the active region itself is damaged: the store leaves it
    /// (one compaction into the other region) before it takes a write.
    #[must_use]
    pub fn region_damaged(&self) -> bool {
        self.bad_blocks > 0 || self.gaps > 0 || self.tail_damage
    }
}

/// TASK-0027 replay-side verify (only with the enc context present):
/// returns true when `record` carries a sealed value that fails its AEAD
/// open — the caller skips it; a failing txn chunk additionally poisons the
/// whole transaction (both-or-neither). Legacy plaintext under enrolled
/// prefixes replays untouched (pre-enable migration).
pub(crate) fn enc_rejects(
    ctx: Option<&enc::EncContext>,
    replayer: &mut Replayer,
    record: &JournalRecord,
) -> bool {
    let Some(ctx) = ctx else { return false };
    match record.op {
        JournalOpCode::Put => {
            enc::is_sealed(&record.value) && !enc::verify(ctx, &record.key, &record.value)
        }
        JournalOpCode::TxnPayload if record.value.len() >= 8 => {
            let chunk = &record.value[8..];
            if enc::is_sealed(chunk) && !enc::verify(ctx, &record.key, chunk) {
                replayer.poison(le64(&record.value));
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

pub(crate) fn le64(value: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    let len = core::cmp::min(value.len(), 8);
    buf[..len].copy_from_slice(&value[..len]);
    u64::from_le_bytes(buf)
}

pub(crate) fn le32(value: &[u8]) -> u32 {
    let mut buf = [0u8; 4];
    let len = core::cmp::min(value.len(), 4);
    buf[..len].copy_from_slice(&value[..len]);
    u32::from_le_bytes(buf)
}

/// Every id a record carries is noted before anything else looks at it, so
/// a rejected or orphaned record still burns its id.
fn note_ids(replayer: &mut Replayer, record: &JournalRecord) {
    match record.op {
        JournalOpCode::Put => {
            if let Some(id) = enc::sealed_txn_id(&record.value) {
                replayer.note_id(id);
            }
        }
        JournalOpCode::TxnPrepare
        | JournalOpCode::TxnPayload
        | JournalOpCode::TxnCommit
        | JournalOpCode::TxnAbort
            if record.value.len() >= 8 =>
        {
            replayer.note_id(le64(&record.value));
        }
        _ => {}
    }
}

impl<B: BlockDevice> JournalEngine<B> {
    /// Detect the layout and replay the store into the in-memory map.
    /// Open transactions are discarded (crash-equivalent restart).
    pub(crate) fn mount(&mut self) -> Result<(), StatefsError> {
        self.kv.clear();
        self.txns.clear();
        self.write_pos = 0;
        self.record_count = 0;
        self.replayed_count = 0;
        self.replay_orphans = 0;
        self.replay_enc_rejects = 0;
        self.region_first_block = 0;
        self.region_block_count = 0;
        self.generation = 0;
        self.sb = None;
        self.sb_pair_dirty = false;
        self.snapshot_bytes = 0;
        self.needs_rotation = true;
        self.frozen = false;
        self.scrub_clear_to = 0;
        self.scrub_shield = None;
        self.compact_retry_at = 0;
        self.txn_limit = 0;
        self.report = MountReport::default();
        self.lost = LostIntervals::default();
        self.layout = StoreLayout::Blank;
        self.geometry = Geometry::for_device(self.device.block_size(), self.device.block_count());

        let (detected, probe) = legacy::detect(&self.device)?;
        self.probe_block = probe;
        match detected {
            Detected::Blank => {}
            Detected::LegacyV1 => {
                self.layout = StoreLayout::LegacyV1;
                self.region_block_count = self.device.block_count();
                self.replay_legacy()?;
            }
            Detected::LegacyV2 { active, generation } => {
                let (blocks, a_first, b_first) =
                    legacy::legacy_region_geometry(self.device.block_count())
                        .ok_or(StatefsError::Corrupted)?;
                self.layout = StoreLayout::LegacyV2;
                self.region_first_block = if active == 0 { a_first } else { b_first };
                self.region_block_count = blocks;
                self.generation = generation;
                self.replay_legacy()?;
            }
            Detected::V3 { sb, winner, other } => self.mount_v3(sb, winner, other)?,
        }
        self.report.layout = self.layout;
        if self.layout != StoreLayout::V3 {
            self.report.exact = true;
        }
        Ok(())
    }

    fn mount_v3(
        &mut self,
        sb: Superblock,
        winner: SbCopy,
        other: OtherCopy,
    ) -> Result<(), StatefsError> {
        let geometry = self.geometry.ok_or(StatefsError::Corrupted)?;
        // Bound what the superblock claims before anything trusts it.
        let snapshot_bytes = sb.snapshot_bytes as usize;
        if snapshot_bytes < RECORD_HEADER_SIZE + 8
            || snapshot_bytes > geometry.region_stream_bytes()
        {
            return Err(StatefsError::Corrupted);
        }
        let region_first = geometry.region_first(sb.active);
        let probe = self.probe_block;
        let enc_ctx = self.enc.as_ref();
        let device = &self.device;

        let mut scanner = RegionScanner::new(device, &geometry, region_first, sb.generation, probe);
        let mut replayer = Replayer::new();
        let mut kv: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut report = MountReport {
            superblock: match (other, winner) {
                (OtherCopy::Bad, SbCopy::Primary) => SuperblockState::SecondaryBad,
                (OtherCopy::Bad, SbCopy::Secondary) => SuperblockState::PrimaryBad,
                _ => SuperblockState::Ok,
            },
            ..MountReport::default()
        };
        let mut lost = LostIntervals::default();
        // A snapshot gap waits for the key of the next snapshot record.
        let mut pending_hi = false;
        let mut snapshot_open = true;
        let mut snapshot_exact = true;
        let mut tail_gaps = 0usize;
        let mut records = 0usize;
        let mut enc_rejected = 0usize;

        let end = loop {
            if records >= MAX_REPLAY_RECORDS {
                return Err(StatefsError::ReplayLimitExceeded);
            }
            let event = scanner.next_event()?;
            // The scan reaches the end of the snapshot: repair it before
            // the first appended record is applied.
            let reaches_tail = match &event {
                ScanEvent::Record { pos, .. } => *pos >= snapshot_bytes,
                ScanEvent::Gap { .. } => false,
                ScanEvent::End(_) => true,
            };
            if let ScanEvent::End(end) = &event {
                if snapshot_open && end.head < snapshot_bytes {
                    // The journal ends inside the snapshot.
                    report.gaps += 1;
                    report.lost_bytes += snapshot_bytes - end.head;
                    note_snapshot_gap(&mut lost, &kv, pending_hi);
                    pending_hi = false;
                }
            }
            if reaches_tail && snapshot_open {
                snapshot_open = false;
                if !lost.is_empty() {
                    let restored = repair::restore_from_previous(
                        device, &geometry, &sb, probe, enc_ctx, &kv, &lost,
                    )?;
                    match restored {
                        Some(restored) => {
                            report.repaired_keys = restored.len();
                            kv.extend(restored);
                            lost = LostIntervals::default();
                        }
                        None => snapshot_exact = false,
                    }
                }
            }
            match event {
                ScanEvent::End(end) => break end,
                ScanEvent::Gap { from, to } => {
                    report.gaps += 1;
                    report.lost_bytes += to.saturating_sub(from);
                    if snapshot_open && from < snapshot_bytes {
                        note_snapshot_gap(&mut lost, &kv, pending_hi);
                        // A gap that runs to the snapshot's end has no
                        // upper key: the next record is an appended one.
                        pending_hi = to < snapshot_bytes;
                    }
                    if to > snapshot_bytes {
                        // Appended records were lost: every transaction
                        // open here may miss a PAYLOAD.
                        tail_gaps += 1;
                        replayer.on_gap();
                    }
                }
                ScanEvent::Record { pos, record, .. } => {
                    records += 1;
                    if pos == 0 {
                        // The checkpoint is a cross-check of the superblock.
                        let agrees = record.op == JournalOpCode::Checkpoint
                            && le32(&record.value) == sb.generation
                            && le32(record.value.get(4..).unwrap_or(&[])) == sb.entries;
                        if !agrees {
                            return Err(StatefsError::Corrupted);
                        }
                        continue;
                    }
                    if record.op == JournalOpCode::Checkpoint {
                        report.ignored_checkpoints += 1;
                        replayer.note_ignored();
                        continue;
                    }
                    if pending_hi {
                        if let Some(interval) = lost.intervals.last_mut() {
                            interval.hi = Some(record.key.clone());
                        }
                        pending_hi = false;
                    }
                    note_ids(&mut replayer, &record);
                    if enc_rejects(enc_ctx, &mut replayer, &record) {
                        enc_rejected += 1;
                    } else {
                        replayer.apply(&mut kv, record);
                    }
                }
            }
        };
        report.bad_blocks = scanner.bad_blocks;
        report.run_exceeded = scanner.run_exceeded;
        report.torn_tail = end.torn_tail;
        // A journal that ends inside its snapshot, or behind a run of
        // damage too long to cross, may have lost records nobody can name:
        // that is damage at the tail whatever the blocks look like.
        let cut_short = end.head < snapshot_bytes || scanner.run_exceeded;
        report.tail_damage = end.tail_damage || cut_short;
        report.exact = snapshot_exact && tail_gaps == 0 && !report.tail_damage;

        let outcome = replayer.finish();
        let seen = core::cmp::max(sb.txn_floor, outcome.next_txn);
        // An id may lie in what was lost or cut: only a clean or exactly
        // repaired mount continues below the limit.
        let next_txn = if report.exact && !end.torn_tail {
            seen
        } else {
            report.txn_jump = true;
            core::cmp::max(seen, sb.txn_limit)
        };

        self.kv = kv;
        self.layout = StoreLayout::V3;
        self.region_first_block = region_first;
        self.region_block_count = geometry.region_blocks;
        self.generation = sb.generation;
        self.sb = Some(sb);
        self.sb_pair_dirty = other != OtherCopy::Same;
        self.snapshot_bytes = snapshot_bytes;
        self.write_pos = end.head;
        self.record_count = records;
        self.replayed_count = records;
        self.replay_orphans = outcome.orphans;
        self.replay_enc_rejects = enc_rejected;
        self.next_txn = next_txn;
        // With the pair in doubt no id is handed out before it is rewritten.
        self.txn_limit = if self.sb_pair_dirty { 0 } else { sb.txn_limit };
        self.needs_rotation = report.region_damaged();
        self.lost = lost;
        self.report = report;
        Ok(())
    }

    /// What the most recent mount found.
    #[must_use]
    pub fn mount_report(&self) -> &MountReport {
        &self.report
    }

    /// Key ranges whose records the most recent mount lost in the snapshot
    /// and could not restore with proof (RFC-0139: a miss inside one is
    /// `Damaged`, not `NotFound`). Empty after a clean or exact mount.
    #[must_use]
    pub fn lost_intervals(&self) -> &LostIntervals {
        &self.lost
    }

    /// The layout the engine stands on now.
    #[must_use]
    pub fn layout(&self) -> StoreLayout {
        self.layout
    }

    /// True while damage is known and the next mutation rotates first.
    #[must_use]
    pub fn needs_rotation(&self) -> bool {
        self.needs_rotation
    }
}

/// Record a snapshot gap: it lost exactly the keys above the last snapshot
/// key replay holds (the snapshot is in key order). A gap still waiting for
/// its upper key is closed without one.
fn note_snapshot_gap(lost: &mut LostIntervals, kv: &BTreeMap<String, Vec<u8>>, pending_hi: bool) {
    if pending_hi {
        // Two gaps with no snapshot record between them are one interval.
        return;
    }
    if lost.intervals.len() >= MAX_GAPS {
        lost.overflow = true;
        return;
    }
    lost.intervals.push(LostInterval { lo: kv.keys().next_back().cloned(), hi: None });
}
