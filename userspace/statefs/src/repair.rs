// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Repair of a damaged snapshot from the previous generation
//! (RFC-0139). A snapshot is `CHECKPOINT` plus Puts in ascending key order,
//! so a gap between the last good key `lo` and the next good key `hi` lost
//! exactly the keys in `(lo, hi)`. Those keys are read from the inactive
//! region (the previous generation's journal, replayed through the same
//! walker) and inserted ONLY with proof: the snapshot re-serialized from
//! recovered + restored entries must have the length, the entry count and
//! the crc32c the superblock carries. Without proof nothing is inserted and
//! the intervals stay as lost intervals. The snapshot serializer here is
//! the one compaction uses.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Unstable (container v3)
//! TEST_COVERAGE: Unit tests below; tests/damage/ (tests 2, 3, 4, 14, 33)

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use storage::BlockDevice;

use crate::frame::Geometry;
use crate::journal_v2::{JournalOpCode, Replayer};
use crate::mount::{enc_rejects, le32};
use crate::record::encode_record_into;
use crate::scan::{RegionScanner, ScanEvent};
use crate::superblock::Superblock;
use crate::{enc, Crc32c, StatefsError, MAX_REPLAY_RECORDS};

/// Snapshot gaps a mount keeps apart; above it no repair is tried and every
/// key counts as possibly lost.
pub const MAX_GAPS: usize = 16;

/// A key range whose snapshot records were lost: the keys strictly between
/// `lo` and `hi` (`None` = unbounded on that side).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostInterval {
    pub lo: Option<String>,
    pub hi: Option<String>,
}

impl LostInterval {
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.lo.as_deref().is_none_or(|lo| key > lo) && self.hi.as_deref().is_none_or(|hi| key < hi)
    }
}

/// The key ranges a mount could not account for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LostIntervals {
    pub intervals: Vec<LostInterval>,
    /// More than `MAX_GAPS` gaps: every key may have been lost.
    pub overflow: bool,
}

impl LostIntervals {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.intervals.is_empty() && !self.overflow
    }

    /// True when a record of `key` may have been in a lost range.
    #[must_use]
    pub fn may_have_lost(&self, key: &str) -> bool {
        self.overflow || self.intervals.iter().any(|i| i.contains(key))
    }

    /// Add another mount's intervals (statefsd keeps them for the boot).
    pub fn merge(&mut self, other: &Self) {
        self.overflow |= other.overflow;
        for interval in &other.intervals {
            if self.intervals.contains(interval) {
                continue;
            }
            if self.intervals.len() >= MAX_GAPS {
                self.overflow = true;
                break;
            }
            self.intervals.push(interval.clone());
        }
    }
}

/// Serialize a snapshot stream: `CHECKPOINT{generation, entries}` and one
/// Put per entry, in the order given (callers pass key order). After each
/// record `each` sees the buffer: compaction lets it grow, the repair proof
/// feeds its checksum and clears it.
pub(crate) fn write_snapshot<'a, I, F>(
    generation: u32,
    entries: u32,
    items: I,
    out: &mut Vec<u8>,
    mut each: F,
) where
    I: Iterator<Item = (&'a String, &'a Vec<u8>)>,
    F: FnMut(&mut Vec<u8>),
{
    let mut value = [0u8; 8];
    value[..4].copy_from_slice(&generation.to_le_bytes());
    value[4..].copy_from_slice(&entries.to_le_bytes());
    encode_record_into(out, JournalOpCode::Checkpoint, "", &value);
    each(out);
    for (key, value) in items {
        encode_record_into(out, JournalOpCode::Put, key, value);
        each(out);
    }
}

/// Feed one serialized record into the snapshot checksum: every byte but
/// the record's own trailing CRC. A CRC over records that each end in their
/// own CRC depends only on the record LENGTHS (the register is driven to a
/// content-independent residue behind every record), so the stream bytes
/// as they lie on the medium prove nothing about the values.
pub(crate) fn feed_record(crc: &mut Crc32c, record: &[u8]) {
    crc.update(&record[..record.len().saturating_sub(4)]);
}

/// The snapshot checksum of a serialized snapshot stream (the value the
/// superblock carries). `None` = `stream` is not a run of whole records.
#[must_use]
pub fn snapshot_crc(stream: &[u8]) -> Option<u32> {
    let mut crc = Crc32c::new();
    let mut pos = 0usize;
    while pos < stream.len() {
        let len = crate::journal_v2::checked_record_len(&stream[pos..])?;
        feed_record(&mut crc, stream.get(pos..pos.checked_add(len)?)?);
        pos += len;
    }
    Some(crc.finish())
}

/// Two key-ordered maps with no key in common, merged in key order.
struct Merged<'a> {
    a: core::iter::Peekable<alloc::collections::btree_map::Iter<'a, String, Vec<u8>>>,
    b: core::iter::Peekable<alloc::collections::btree_map::Iter<'a, String, Vec<u8>>>,
}

impl<'a> Iterator for Merged<'a> {
    type Item = (&'a String, &'a Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        match (self.a.peek(), self.b.peek()) {
            (Some((ka, _)), Some((kb, _))) => {
                if ka <= kb {
                    self.a.next()
                } else {
                    self.b.next()
                }
            }
            (Some(_), None) => self.a.next(),
            _ => self.b.next(),
        }
    }
}

/// True when `recovered` plus `restored` serialize to exactly the snapshot
/// the superblock describes: length, entry count and checksum.
fn proves(
    sb: &Superblock,
    recovered: &BTreeMap<String, Vec<u8>>,
    restored: &BTreeMap<String, Vec<u8>>,
) -> bool {
    if restored.keys().any(|key| recovered.contains_key(key)) {
        return false;
    }
    let count = recovered.len().saturating_add(restored.len());
    if u32::try_from(count) != Ok(sb.entries) {
        return false;
    }
    let merged = Merged { a: recovered.iter().peekable(), b: restored.iter().peekable() };
    let mut crc = Crc32c::new();
    let mut len = 0usize;
    let mut scratch = Vec::new();
    write_snapshot(sb.generation, sb.entries, merged, &mut scratch, |buf| {
        feed_record(&mut crc, buf);
        len = len.saturating_add(buf.len());
        buf.clear();
    });
    len == sb.snapshot_bytes as usize && crc.finish() == sb.snapshot_crc
}

/// Read the keys of the lost intervals from the previous generation's
/// journal in the inactive region. `Ok(Some(map))` = restored WITH proof;
/// `Ok(None)` = no proof, nothing to insert; `Err` = the transport is gone.
pub(crate) fn restore_from_previous<D: BlockDevice>(
    device: &D,
    geometry: &Geometry,
    sb: &Superblock,
    probe: u64,
    enc_ctx: Option<&enc::EncContext>,
    recovered: &BTreeMap<String, Vec<u8>>,
    lost: &LostIntervals,
) -> Result<Option<BTreeMap<String, Vec<u8>>>, StatefsError> {
    if lost.overflow || lost.intervals.is_empty() || sb.generation < 2 {
        return Ok(None);
    }
    let previous = sb.generation - 1;
    let inactive_first = geometry.region_first(1 - sb.active.min(1));
    let mut scanner = RegionScanner::new(device, geometry, inactive_first, previous, probe);
    let mut replayer = Replayer::new();
    // Holds only keys of the lost intervals.
    let mut restored: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut records = 0usize;
    loop {
        if records >= MAX_REPLAY_RECORDS {
            return Ok(None);
        }
        match scanner.next_event()? {
            // The source must be clean: no gap, no bad block.
            ScanEvent::Gap { .. } => return Ok(None),
            ScanEvent::End(end) => {
                if end.tail_damage || scanner.bad_blocks > 0 || scanner.run_exceeded || records == 0
                {
                    return Ok(None);
                }
                break;
            }
            ScanEvent::Record { pos, record, .. } => {
                records += 1;
                if pos == 0 {
                    let opens =
                        record.op == JournalOpCode::Checkpoint && le32(&record.value) == previous;
                    if !opens {
                        return Ok(None);
                    }
                    continue;
                }
                match record.op {
                    JournalOpCode::Checkpoint => continue,
                    JournalOpCode::Put | JournalOpCode::Delete
                        if !lost.may_have_lost(&record.key) =>
                    {
                        continue
                    }
                    _ => {}
                }
                if enc_rejects(enc_ctx, &mut replayer, &record) {
                    continue;
                }
                let commit = record.op == JournalOpCode::TxnCommit;
                replayer.apply(&mut restored, record);
                if commit {
                    restored.retain(|key, _| lost.may_have_lost(key));
                }
            }
        }
    }
    if proves(sb, recovered, &restored) {
        Ok(Some(restored))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interval(lo: Option<&str>, hi: Option<&str>) -> LostInterval {
        LostInterval { lo: lo.map(String::from), hi: hi.map(String::from) }
    }

    #[test]
    fn interval_bounds_are_exclusive() {
        let i = interval(Some("/state/b"), Some("/state/d"));
        assert!(i.contains("/state/c"));
        assert!(!i.contains("/state/b"));
        assert!(!i.contains("/state/d"));
        assert!(!i.contains("/state/a"));
        assert!(interval(None, Some("/state/b")).contains("/state/a"));
        assert!(interval(Some("/state/b"), None).contains("/state/z"));
        assert!(interval(None, None).contains("/state/anything"));
    }

    #[test]
    fn merge_keeps_intervals_and_overflows_above_the_bound() {
        let mut all = LostIntervals::default();
        assert!(all.is_empty());
        let mut one = LostIntervals::default();
        one.intervals.push(interval(Some("/state/a"), Some("/state/c")));
        all.merge(&one);
        all.merge(&one);
        assert_eq!(all.intervals.len(), 1, "the same interval is kept once");
        assert!(all.may_have_lost("/state/b"));
        assert!(!all.may_have_lost("/state/x"));
        let mut many = LostIntervals::default();
        for i in 0..MAX_GAPS {
            let lo = alloc::format!("/state/k{i:02}");
            let hi = alloc::format!("/state/k{i:02}z");
            many.intervals.push(interval(Some(&lo), Some(&hi)));
        }
        all.merge(&many);
        assert!(all.overflow, "above the bound every key may be lost");
        assert!(all.may_have_lost("/state/x"));
    }

    #[test]
    fn test_reject_restored_entries_without_matching_checksum() {
        let mut full: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (key, value) in [("/state/a", "1"), ("/state/b", "2"), ("/state/c", "3")] {
            full.insert(String::from(key), value.as_bytes().to_vec());
        }
        let mut stream = Vec::new();
        write_snapshot(4, 3, full.iter(), &mut stream, |_| {});
        let sb = Superblock {
            active: 0,
            generation: 4,
            entries: 3,
            snapshot_bytes: stream.len() as u32,
            snapshot_crc: snapshot_crc(&stream).expect("whole records"),
            txn_floor: 1,
            txn_limit: 2,
            sb_seq: 0,
        };
        // The plain CRC of the stream is blind to the values: every record
        // ends in its own CRC. This is why the snapshot checksum skips them.
        let mut other = full.clone();
        other.insert(String::from("/state/b"), b"9".to_vec());
        let mut other_stream = Vec::new();
        write_snapshot(4, 3, other.iter(), &mut other_stream, |_| {});
        assert_eq!(crate::crc32c(&stream), crate::crc32c(&other_stream));
        assert_ne!(snapshot_crc(&stream), snapshot_crc(&other_stream));

        let mut recovered = full.clone();
        let lost_value = recovered.remove("/state/b").expect("entry");
        let mut restored = BTreeMap::new();
        restored.insert(String::from("/state/b"), lost_value);
        assert!(proves(&sb, &recovered, &restored));
        // Same length, same count, another value: no proof.
        restored.insert(String::from("/state/b"), b"9".to_vec());
        assert!(!proves(&sb, &recovered, &restored));
        // A key replay already holds must not come back from the source.
        restored.insert(String::from("/state/a"), b"1".to_vec());
        assert!(!proves(&sb, &recovered, &restored));
        // Nothing restored: the count is short.
        assert!(!proves(&sb, &recovered, &BTreeMap::new()));
    }
}
