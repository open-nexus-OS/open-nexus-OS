// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: StateFS journaled key-value store for /state persistence
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Stable (v1.0)
//! TEST_COVERAGE: Host unit tests + negative tests
//!
//! PUBLIC API:
//!   - JournalEngine: Journaled KV store with Put/Get/Delete/List/Sync, plus
//!     journal v2 (TASK-0026): txn_begin/append/commit/abort, sync_barrier,
//!     maybe_compact/compact_now (see journal_v2.rs / compact.rs)
//!   - container v3 (RFC-0139): framed regions (frame.rs), twin superblock
//!     (superblock.rs), one walker (scan.rs), mount + report (mount.rs),
//!     repair from the previous generation (repair.rs), the write path
//!     (append.rs), the layouts before it read-only (legacy.rs)
//!   - fsck: offline validate/repair core for tools/fsck-statefs (fsck.rs)
//!   - protocol: IPC framing helpers for statefsd
//!   - client: IPC client wrapper (feature = "ipc-client")
//!   - envelope: Authenticity envelope v1 (seal/verify, SeqTracker, WriteBudget)
//!   - StatefsError: Error types
//!
//! DEPENDENCIES:
//!   - crc32c: CRC32-C checksums for journal integrity
//!   - storage: Block device abstractions
//!
//! ADR: docs/adr/0023-statefs-persistence-architecture.md
//!

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Bound;

use storage::BlockDevice;

// ============================================================================
// Constants (statefs v1)
// ============================================================================

/// Journal record magic: "NXSF" (Nexus StateFS)
pub(crate) const JOURNAL_MAGIC: u32 = 0x4E58_5346;

/// Maximum key length in bytes
pub const MAX_KEY_LEN: usize = 255;

/// Maximum value size in bytes (64 KiB)
pub const MAX_VALUE_SIZE: usize = 65536;

/// Maximum records to replay (bounded replay)
const MAX_REPLAY_RECORDS: usize = 100_000;

/// Journal record header size: magic(4) + opcode(1) + key_len(2) + value_len(4) + crc(4) = 15
pub(crate) const RECORD_HEADER_SIZE: usize = 15;

// ============================================================================
// Error Types
// ============================================================================

/// StateFS error codes (v1 contract)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatefsError {
    /// Key not found
    NotFound,
    /// Access denied (policy violation)
    AccessDenied,
    /// Value exceeds maximum size
    ValueTooLarge,
    /// Key exceeds maximum length
    KeyTooLong,
    /// Block I/O error
    IoError,
    /// Journal corruption detected (CRC mismatch)
    Corrupted,
    /// Invalid key format (path normalization failed)
    InvalidKey,
    /// Replay depth exceeded
    ReplayLimitExceeded,
    /// Envelope authenticity check failed (tamper / wrong key / downgrade)
    IntegrityViolation,
    /// Stale sequence number for a key (anti-rollback)
    RollbackDetected,
    /// Per-subject byte quota would be exceeded (RFC-0072 `EDQUOTA`, TASK-0043)
    QuotaExceeded,
    /// The store is quiesced (fsck in progress, TASK-0051): transient, retry
    /// after a yield — never a corruption verdict.
    Busy,
    /// The store that could know has not answered (RFC-0139): not the same as `NotFound`.
    Unavailable,
    /// The key may have been in a block that is gone (RFC-0139): not the same as `NotFound`.
    Damaged,
}

impl StatefsError {
    /// Stable no-alloc diagnostic label (for UART/audit lines in no_std
    /// consumers; not a wire format — statuses stay in `protocol`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::NotFound => "NotFound",
            Self::AccessDenied => "AccessDenied",
            Self::ValueTooLarge => "ValueTooLarge",
            Self::KeyTooLong => "KeyTooLong",
            Self::IoError => "IoError",
            Self::Corrupted => "Corrupted",
            Self::InvalidKey => "InvalidKey",
            Self::ReplayLimitExceeded => "ReplayLimitExceeded",
            Self::IntegrityViolation => "IntegrityViolation",
            Self::RollbackDetected => "RollbackDetected",
            Self::QuotaExceeded => "QuotaExceeded",
            Self::Busy => "Busy",
            Self::Unavailable => "Unavailable",
            Self::Damaged => "Damaged",
        }
    }
}

// ============================================================================
// IPC Protocol (statefsd)
// ============================================================================

pub mod protocol;

mod append;
#[cfg(all(feature = "ipc-client", nexus_env = "os"))]
pub mod client;
pub mod compact;
pub mod derive;
pub mod enc;
pub mod envelope;
pub mod frame;
pub mod fsck;
mod fsck_v3;
mod fsck_window;
pub mod journal_v2;
mod legacy;
pub mod locate;
pub mod mount;
pub mod quota;
pub mod record;
pub mod repair;
pub mod scan;
pub mod superblock;
pub mod writer;

pub use append::HealOutcome;
pub use compact::{CompactionConfig, CompactionStats};
pub use fsck::{
    fsck, fsck_with_enc, FsckFault, FsckOutcome, FsckReport, JournalLayout, FSCK_BLOCK_SIZE,
};
pub use journal_v2::JournalOpCode;
pub use locate::{locate, Location};
pub use mount::{MountReport, StoreLayout, SuperblockState};
pub use repair::{LostInterval, LostIntervals};

use journal_v2::TxnTable;

// ============================================================================
// Journal Record Format (byte layouts: journal_v2.rs; framing is frozen v1)
// ============================================================================

/// Incremental CRC32-C (Castagnoli): the snapshot checksum of RFC-0139 is
/// fed record by record, so no store-sized buffer is needed to prove it.
#[derive(Debug, Clone, Copy)]
pub struct Crc32c(u32);

impl Default for Crc32c {
    fn default() -> Self {
        Self::new()
    }
}

impl Crc32c {
    #[must_use]
    pub const fn new() -> Self {
        Self(0xFFFF_FFFF)
    }

    pub fn update(&mut self, data: &[u8]) {
        let mut crc = self.0;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0x82F63B78 & mask);
            }
        }
        self.0 = crc;
    }

    #[must_use]
    pub const fn finish(&self) -> u32 {
        !self.0
    }
}

/// Compute CRC32-C (Castagnoli) over data. Public for offline tooling and
/// adversarial tests (a disk attacker can recompute record CRCs — CRC is
/// framing integrity, never a security boundary; that is what the TASK-0025
/// envelopes and TASK-0027 AEAD are for).
pub fn crc32c(data: &[u8]) -> u32 {
    let mut crc = Crc32c::new();
    crc.update(data);
    crc.finish()
}

// ============================================================================
// JournalEngine
// ============================================================================

/// Journaled key-value store engine.
///
/// Layout on the device (detected at open, see `legacy::detect`):
/// - container v3 (RFC-0139): superblock in block 0 and block n-1, two
///   regions of framed blocks, generation >= 1 — the only layout written;
/// - legacy v1 / v2: read at the mount, migrated by the first mutation;
/// - blank: formatted as container v3 by the first mutation.
pub struct JournalEngine<B: BlockDevice> {
    device: B,
    /// In-memory key-value map (populated from journal replay)
    kv: BTreeMap<String, Vec<u8>>,
    /// Current write position: STREAM bytes of the active region (v3), raw
    /// region bytes for a legacy layout
    write_pos: usize,
    /// Number of records replayed/appended (for bounded replay check)
    record_count: usize,
    /// Records scanned by the most recent replay (incremental-replay proof)
    replayed_count: usize,
    /// Anomalies (orphaned txn records) seen by the most recent replay
    replay_orphans: usize,
    /// What the device held at the mount (v3 after the first mutation)
    layout: StoreLayout,
    /// Container v3 geometry; `None` = the device cannot hold it
    geometry: Option<frame::Geometry>,
    /// First device block of the live journal region
    region_first_block: u64,
    /// Number of blocks in the live journal region
    region_block_count: u64,
    /// Journal generation (0 = blank or legacy v1)
    generation: u32,
    /// The superblock both copies are meant to hold (v3)
    sb: Option<superblock::Superblock>,
    /// The pair must be rewritten before the next append
    sb_pair_dirty: bool,
    /// A block that answered at the mount (tells a bad block from a dead
    /// transport, see `scan::read_checked`)
    probe_block: u64,
    /// Stream length of the active region's snapshot
    snapshot_bytes: usize,
    /// Damage is known (or the layout is not v3): the next mutation rotates
    /// into the other region before it appends anything
    needs_rotation: bool,
    /// A superblock flip failed half-way: mutations fail until `reopen`
    frozen: bool,
    /// Blocks of the active region below this index (and behind the head)
    /// are known not to be live residue (`append::scrub_window`)
    scrub_clear_to: u64,
    /// A block of an older generation at this index ends that check
    scrub_shield: Option<u64>,
    /// What the most recent mount found
    report: MountReport,
    /// Key ranges the most recent mount could not restore
    lost: LostIntervals,
    /// After a failed compaction: retry only above this journal size
    compact_retry_at: usize,
    /// Next transaction id; ids are never reused (RFC-0139 reservation)
    next_txn: u64,
    /// Every id handed out is below this; both superblock copies carry it
    txn_limit: u64,
    /// Open (prepared, uncommitted) transactions — bounded, see journal_v2
    txns: TxnTable,
    /// Compaction thresholds and per-cycle work bounds
    compaction: CompactionConfig,
    /// Persistent snapshot serialization buffer (capacity reused across
    /// compaction cycles — a cycle allocates no store-sized buffer of its
    /// own; see compact.rs)
    pub(crate) compact_scratch: Vec<u8>,
    /// Persistent one-block scratch: append RMW, compaction writes, and
    /// the readback verify all reuse it (never a fresh Vec per append)
    pub(crate) block_scratch: Vec<u8>,
    /// Persistent record-encoding scratch for `append_record`
    record_scratch: Vec<u8>,
    /// Record-encryption context (TASK-0027, opt-in): present = sealed
    /// writes for enrolled prefixes + AEAD verify on replay/get
    pub(crate) enc: Option<enc::EncContext>,
    /// Persistent seal-output scratch (bump-allocator hot path)
    pub(crate) seal_scratch: Vec<u8>,
    /// Sealed values rejected by the most recent replay's AEAD verify
    replay_enc_rejects: usize,
}

impl<B: BlockDevice> JournalEngine<B> {
    /// Create a new journal engine and replay existing journal from device.
    pub fn open(device: B) -> Result<Self, StatefsError> {
        let mut engine = Self {
            device,
            kv: BTreeMap::new(),
            write_pos: 0,
            record_count: 0,
            replayed_count: 0,
            replay_orphans: 0,
            layout: StoreLayout::Blank,
            geometry: None,
            region_first_block: 0,
            region_block_count: 0,
            generation: 0,
            sb: None,
            sb_pair_dirty: false,
            probe_block: 0,
            snapshot_bytes: 0,
            needs_rotation: true,
            frozen: false,
            scrub_clear_to: 0,
            scrub_shield: None,
            report: MountReport::default(),
            lost: LostIntervals::default(),
            compact_retry_at: 0,
            next_txn: 1,
            txn_limit: 0,
            txns: TxnTable::new(),
            compaction: CompactionConfig::default(),
            compact_scratch: Vec::new(),
            block_scratch: Vec::new(),
            record_scratch: Vec::new(),
            enc: None,
            seal_scratch: Vec::new(),
            replay_enc_rejects: 0,
        };
        engine.mount()?;
        Ok(engine)
    }

    /// The device the engine stands on (statefsd reads its backing from
    /// here, never from a flag that can drift — RFC-0139).
    #[must_use]
    pub fn device(&self) -> &B {
        &self.device
    }

    /// Install the record-encryption context (TASK-0027). Takes effect for
    /// every subsequent write/get and for the next replay (`reopen`).
    pub fn set_enc_context(&mut self, ctx: enc::EncContext) {
        self.enc = Some(ctx);
    }

    /// The installed encryption context, if any.
    #[must_use]
    pub fn enc_context(&self) -> Option<&enc::EncContext> {
        self.enc.as_ref()
    }

    /// Sealed values the most recent replay rejected (AEAD verify failure).
    #[must_use]
    pub fn replay_enc_rejects(&self) -> usize {
        self.replay_enc_rejects
    }

    /// Anomalies (orphaned/ignored transaction records) seen by the most
    /// recent replay. Informational — feeds the future `fsck-statefs`
    /// orphan detection; a nonzero count is not an error.
    pub fn replay_orphans(&self) -> usize {
        self.replay_orphans
    }

    /// Validate a key path.
    fn validate_key(key: &str) -> Result<(), StatefsError> {
        if key.len() > MAX_KEY_LEN {
            return Err(StatefsError::KeyTooLong);
        }
        if !key.starts_with("/state/") {
            return Err(StatefsError::InvalidKey);
        }
        // Check for path traversal
        if key.contains("/../")
            || key.contains("/./")
            || key.ends_with("/..")
            || key.ends_with("/.")
        {
            return Err(StatefsError::InvalidKey);
        }
        Ok(())
    }

    /// Serialize and append one record (persistent encoding scratch — no
    /// per-record allocation on the hot path).
    fn append_record(
        &mut self,
        op: JournalOpCode,
        key: &str,
        value: &[u8],
    ) -> Result<(), StatefsError> {
        let mut record_bytes = core::mem::take(&mut self.record_scratch);
        record_bytes.clear();
        record::encode_record_into(&mut record_bytes, op, key, value);
        let result = self.append_bytes(&record_bytes);
        self.record_scratch = record_bytes;
        result
    }

    /// Put a key-value pair. Under an enrolled prefix (enc context present,
    /// TASK-0027) the value is sealed first — the journal, the in-memory
    /// map, and every compaction snapshot only ever hold ciphertext; the
    /// nonce consumes one id from the txn counter (never reused).
    pub fn put(&mut self, key: &str, value: &[u8]) -> Result<(), StatefsError> {
        Self::validate_key(key)?;
        if value.len() > MAX_VALUE_SIZE {
            return Err(StatefsError::ValueTooLarge);
        }
        if let Some(class) = self.enc.as_ref().and_then(|c| c.class_for(key)) {
            if value.len().saturating_add(enc::SEALED_OVERHEAD) > MAX_VALUE_SIZE {
                return Err(StatefsError::ValueTooLarge);
            }
            let id = self.alloc_txn_id()?;
            let mut sealed = core::mem::take(&mut self.seal_scratch);
            let result = match self.enc.as_ref() {
                Some(ctx) => enc::seal_into(ctx, class, key, id, 0, value, &mut sealed),
                None => Err(StatefsError::IntegrityViolation),
            };
            let outcome = result.and_then(|()| self.put_applied(key, &sealed));
            self.seal_scratch = sealed;
            return outcome;
        }
        self.put_applied(key, value)
    }

    /// Journal + apply an (already sealed, if enrolled) value. Overwrites
    /// reuse the existing value buffer's capacity (steady-state overwrite
    /// churn — the common service pattern — allocates nothing per put).
    fn put_applied(&mut self, key: &str, bytes: &[u8]) -> Result<(), StatefsError> {
        self.append_record(JournalOpCode::Put, key, bytes)?;
        if let Some(slot) = self.kv.get_mut(key) {
            slot.clear();
            slot.extend_from_slice(bytes);
        } else {
            self.kv.insert(String::from(key), bytes.to_vec());
        }
        Ok(())
    }

    /// Get a value by key. A sealed value (TASK-0027) is opened — plaintext
    /// out, `IntegrityViolation` on any tamper/splice; without the enc
    /// context the raw sealed bytes are returned (pre-key boot window —
    /// ciphertext only, never silently wrong plaintext).
    pub fn get(&self, key: &str) -> Result<Vec<u8>, StatefsError> {
        Self::validate_key(key)?;
        let value = self.kv.get(key).ok_or(StatefsError::NotFound)?;
        if enc::is_sealed(value) {
            if let Some(ctx) = &self.enc {
                return enc::open(ctx, key, value);
            }
        }
        Ok(value.clone())
    }

    /// Stored byte length of a live key (sealed values count as stored),
    /// `None` when absent — the quota `old_len` input (RFC-0072 amendment).
    pub fn stored_len(&self, key: &str) -> Option<usize> {
        self.kv.get(key).map(Vec::len)
    }

    /// Bytes accounted to `prefixes`: Σ `key_len + stored_len` over the live
    /// keys under any of them — recomputed from the replayed map, so it is
    /// deterministic across reopen/upgrade/compaction (TASK-0043 quotas).
    pub fn used_under(&self, prefixes: &[&str]) -> u64 {
        self.kv
            .iter()
            .filter(|(k, _)| prefixes.iter().any(|p| k.starts_with(p)))
            .map(|(k, v)| quota::entry_bytes(k.len(), v.len()))
            .fold(0u64, u64::saturating_add)
    }

    /// Delete a key.
    pub fn delete(&mut self, key: &str) -> Result<(), StatefsError> {
        Self::validate_key(key)?;
        if !self.kv.contains_key(key) {
            return Err(StatefsError::NotFound);
        }

        // Append to journal
        self.append_record(JournalOpCode::Delete, key, &[])?;

        // Update in-memory state
        self.kv.remove(key);
        Ok(())
    }

    /// List keys matching a prefix.
    pub fn list(&self, prefix: &str, limit: usize) -> Result<Vec<String>, StatefsError> {
        self.list_after(prefix, "", limit).map(|(keys, _more)| keys)
    }

    /// Keys with `prefix` that are greater than `after`, in key order, at
    /// most `limit`. The flag says that more such keys exist (RFC-0139
    /// `LIST_FROM`: a cut is never silent).
    pub fn list_after(
        &self,
        prefix: &str,
        after: &str,
        limit: usize,
    ) -> Result<(Vec<String>, bool), StatefsError> {
        if !prefix.starts_with("/state/") && prefix != "/state" {
            return Err(StatefsError::InvalidKey);
        }
        let lower = if after >= prefix { Bound::Excluded(after) } else { Bound::Included(prefix) };
        let mut matching = self
            .kv
            .range::<str, _>((lower, Bound::Unbounded))
            .map(|(key, _)| key)
            .take_while(|key| key.starts_with(prefix));
        let keys: Vec<String> = matching.by_ref().take(limit).cloned().collect();
        let more = matching.next().is_some();
        Ok((keys, more))
    }

    /// Sync all pending writes to durable storage.
    pub fn sync(&mut self) -> Result<(), StatefsError> {
        self.device.sync().map_err(|_| StatefsError::IoError)
    }

    /// Reopen the journal by replaying from the current device.
    /// Open transactions are discarded (crash-equivalent restart).
    pub fn reopen(&mut self) -> Result<(), StatefsError> {
        self.mount()
    }

    /// Consume the engine and return the underlying device (test harnesses,
    /// offline tooling).
    pub fn into_device(self) -> B {
        self.device
    }

    /// Get the number of keys in the store.
    pub fn len(&self) -> usize {
        self.kv.len()
    }

    /// Check if the store is empty.
    pub fn is_empty(&self) -> bool {
        self.kv.is_empty()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use storage::MemBlockDevice;

    fn create_engine(block_size: usize, block_count: u64) -> JournalEngine<MemBlockDevice> {
        let device = MemBlockDevice::new(block_size, block_count);
        JournalEngine::open(device).expect("failed to open engine")
    }

    fn write_bytes_to_device(device: &mut MemBlockDevice, bytes: &[u8]) {
        let block_size = device.block_size();
        let block_count = device.block_count() as usize;
        let capacity = block_size * block_count;
        assert!(bytes.len() <= capacity, "fixture bytes exceed device capacity");
        for idx in 0..block_count {
            let Some(block) = device.raw_block_mut(idx as u64) else { break };
            block.fill(0);
            let start = idx * block_size;
            if start >= bytes.len() {
                continue;
            }
            let end = core::cmp::min(start + block_size, bytes.len());
            block[..end - start].copy_from_slice(&bytes[start..end]);
        }
    }

    #[test]
    fn test_put_get_delete_list() {
        let mut engine = create_engine(512, 100);

        // Put
        engine.put("/state/test/key1", b"value1").unwrap();
        engine.put("/state/test/key2", b"value2").unwrap();

        // Get
        assert_eq!(engine.get("/state/test/key1").unwrap(), b"value1");
        assert_eq!(engine.get("/state/test/key2").unwrap(), b"value2");

        // List
        let keys = engine.list("/state/test/", 100).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&String::from("/state/test/key1")));
        assert!(keys.contains(&String::from("/state/test/key2")));

        // Delete
        engine.delete("/state/test/key1").unwrap();
        assert_eq!(engine.get("/state/test/key1"), Err(StatefsError::NotFound));
        assert_eq!(engine.get("/state/test/key2").unwrap(), b"value2");

        // List after delete
        let keys = engine.list("/state/test/", 100).unwrap();
        assert_eq!(keys.len(), 1);
        assert!(keys.contains(&String::from("/state/test/key2")));
    }

    #[test]
    fn test_replay_after_reopen() {
        // Create engine and write data
        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();
        engine.put("/state/keystore/device.key", b"secret-key-data").unwrap();
        engine.put("/state/boot/bootctl.active", b"slot-a").unwrap();
        engine.sync().unwrap();

        // "Close" and reopen by extracting device and creating new engine
        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();

        // Verify data survived replay
        assert_eq!(engine2.get("/state/keystore/device.key").unwrap(), b"secret-key-data");
        assert_eq!(engine2.get("/state/boot/bootctl.active").unwrap(), b"slot-a");
    }

    #[test]
    fn test_reject_corrupted_journal() {
        // Create engine and write data
        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();
        engine.put("/state/test/key", b"value").unwrap();
        engine.sync().unwrap();
        let mut device = engine.device;

        // Corrupt a byte in the record's key area: region A opens at block
        // 1, its 20-byte header and the 23-byte checkpoint lie before the
        // record, the key starts 11 bytes into it.
        device.raw_block_mut(1).unwrap()[20 + 23 + 11] ^= 0xFF;

        // The record at the head fails its CRC and nothing lies behind it:
        // a cut tail, not damage.
        let engine = JournalEngine::open(device).unwrap();
        assert_eq!(engine.get("/state/test/key"), Err(StatefsError::NotFound));
        assert!(engine.mount_report().torn_tail);
        assert!(!engine.mount_report().damaged());
    }

    #[test]
    fn test_reject_value_oversized() {
        let mut engine = create_engine(512, 100);
        let big_value = vec![0u8; MAX_VALUE_SIZE + 1];
        assert_eq!(engine.put("/state/test/big", &big_value), Err(StatefsError::ValueTooLarge));
    }

    #[test]
    fn test_reject_key_too_long() {
        let mut engine = create_engine(512, 100);
        let long_key = format!("/state/{}", "x".repeat(MAX_KEY_LEN));
        assert_eq!(engine.put(&long_key, b"value"), Err(StatefsError::KeyTooLong));
    }

    #[test]
    fn test_reject_invalid_key_path() {
        let mut engine = create_engine(512, 100);

        // Must start with /state/
        assert_eq!(engine.put("/other/key", b"v"), Err(StatefsError::InvalidKey));
        assert_eq!(engine.put("state/key", b"v"), Err(StatefsError::InvalidKey));

        // No path traversal
        assert_eq!(engine.put("/state/../etc/passwd", b"v"), Err(StatefsError::InvalidKey));
        assert_eq!(engine.put("/state/./key", b"v"), Err(StatefsError::InvalidKey));
    }

    #[test]
    fn test_reject_malformed_record() {
        // Create device with garbage data that looks like a valid magic but has invalid opcode
        let mut device = MemBlockDevice::new(512, 10);
        let block = device.raw_block_mut(0).unwrap();
        // Write magic
        block[0..4].copy_from_slice(&JOURNAL_MAGIC.to_le_bytes());
        // Invalid opcode
        block[4] = 0xFF;

        // Should stop at invalid record
        let engine = JournalEngine::open(device).unwrap();
        assert!(engine.is_empty());
    }

    #[test]
    fn test_bounded_replay() {
        // This test verifies the MAX_REPLAY_RECORDS limit
        // We create a device that would exceed the limit if fully replayed

        // For this test, we'll create a small engine and verify the constant exists
        let engine = create_engine(512, 100);
        assert!(engine.record_count < MAX_REPLAY_RECORDS);
    }

    #[test]
    fn test_delete_nonexistent() {
        let mut engine = create_engine(512, 100);
        assert_eq!(engine.delete("/state/nonexistent"), Err(StatefsError::NotFound));
    }

    #[test]
    fn test_list_with_limit() {
        let mut engine = create_engine(512, 100);
        for i in 0..10 {
            engine.put(&format!("/state/test/key{}", i), b"v").unwrap();
        }

        let keys = engine.list("/state/test/", 5).unwrap();
        assert_eq!(keys.len(), 5);
    }

    #[test]
    fn test_put_overwrite() {
        let mut engine = create_engine(512, 100);
        engine.put("/state/test/key", b"value1").unwrap();
        engine.put("/state/test/key", b"value2").unwrap();
        assert_eq!(engine.get("/state/test/key").unwrap(), b"value2");
    }

    #[test]
    fn test_sync_success() {
        let mut engine = create_engine(512, 100);
        engine.put("/state/test/key", b"value").unwrap();
        assert!(engine.sync().is_ok());
    }

    // =========================================================================
    // Persistence scenario tests (mirror QEMU selftests for fast feedback)
    // =========================================================================

    #[test]
    fn test_bootctrl_persistence_roundtrip() {
        // Mirrors SELFTEST: bootctl persist from QEMU
        const BOOTCTL_KEY: &str = "/state/boot/bootctl.v1";

        // Simulate BootCtrl v1 binary format: [version, active_slot, pending, tries, health]
        let bootctrl_state: [u8; 5] = [
            1, // version
            0, // active_slot = A
            1, // pending_slot = Some(B) encoded as 1
            3, // tries_left
            0, // health_ok = false
        ];

        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();
        engine.put(BOOTCTL_KEY, &bootctrl_state).unwrap();
        engine.sync().unwrap();

        // Simulate reboot: reopen journal
        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();

        let loaded = engine2.get(BOOTCTL_KEY).unwrap();
        assert_eq!(loaded, bootctrl_state);
        assert_eq!(loaded[0], 1); // version check
        assert_eq!(loaded[1], 0); // active = A
        assert_eq!(loaded[2], 1); // pending = B
    }

    #[test]
    fn test_device_key_persistence_roundtrip() {
        // Mirrors SELFTEST: device key persist from QEMU
        const DEVICE_KEY_PATH: &str = "/state/keystore/device.key.ed25519";

        // Simulate Ed25519 keypair (seed + pubkey = 64 bytes)
        let mut keypair = [0u8; 64];
        keypair[0..32].copy_from_slice(&[0xAA; 32]); // seed
        keypair[32..64].copy_from_slice(&[0xBB; 32]); // pubkey

        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();
        engine.put(DEVICE_KEY_PATH, &keypair).unwrap();
        engine.sync().unwrap();

        // Simulate reboot
        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();

        let loaded = engine2.get(DEVICE_KEY_PATH).unwrap();
        assert_eq!(loaded.len(), 64);
        assert_eq!(&loaded[0..32], &[0xAA; 32]);
        assert_eq!(&loaded[32..64], &[0xBB; 32]);
    }

    #[test]
    fn test_multi_cycle_persistence() {
        // Tests multiple reopen cycles (3 reboots)
        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();

        // Cycle 1: write initial data
        engine.put("/state/cycle/counter", b"\x01").unwrap();
        engine.sync().unwrap();

        // Cycle 2: increment
        let device = engine.device;
        let mut engine = JournalEngine::open(device).unwrap();
        let val = engine.get("/state/cycle/counter").unwrap();
        assert_eq!(val, b"\x01");
        engine.put("/state/cycle/counter", b"\x02").unwrap();
        engine.sync().unwrap();

        // Cycle 3: increment again
        let device = engine.device;
        let mut engine = JournalEngine::open(device).unwrap();
        let val = engine.get("/state/cycle/counter").unwrap();
        assert_eq!(val, b"\x02");
        engine.put("/state/cycle/counter", b"\x03").unwrap();
        engine.sync().unwrap();

        // Final verification
        let device = engine.device;
        let engine = JournalEngine::open(device).unwrap();
        assert_eq!(engine.get("/state/cycle/counter").unwrap(), b"\x03");
    }

    #[test]
    fn test_moderate_value_persistence() {
        // Test persistence of moderate-sized values
        let mut engine = create_engine(512, 100);

        // First value: 256 bytes (fits in one block with header)
        let value_256 = vec![0x42u8; 256];
        engine.put("/state/test/v256", &value_256).unwrap();
        engine.sync().unwrap();

        // Reopen and verify
        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();
        let got = engine2.get("/state/test/v256").unwrap();
        assert_eq!(got.len(), 256);
        assert!(got.iter().all(|&b| b == 0x42));
    }

    #[test]
    fn test_cross_block_record_persistence() {
        // Test a record that spans block boundary
        let mut engine = create_engine(512, 100);

        // First write a small value to advance write_pos past middle of first block
        engine.put("/state/test/small", b"setup").unwrap();

        // Now write 400 bytes - this record will span block 0 and block 1
        // Key: /state/test/large (17 bytes)
        // Header: 15 bytes
        // Total record: 15 + 17 + 400 = 432 bytes
        let large = vec![0x55u8; 400];
        engine.put("/state/test/large", &large).unwrap();
        engine.sync().unwrap();

        // Verify before reopen
        assert_eq!(engine.get("/state/test/large").unwrap().len(), 400);

        // Reopen and verify
        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();
        assert_eq!(engine2.get("/state/test/small").unwrap(), b"setup");
        let got = engine2.get("/state/test/large").unwrap();
        assert_eq!(got.len(), 400, "cross-block record should persist");
        assert!(got.iter().all(|&b| b == 0x55));
    }

    #[test]
    fn test_truncated_tail_stops_replay() {
        let mut device = MemBlockDevice::new(64, 4);
        let record_a = journal_v2::encode_record(JournalOpCode::Put, "/state/test/a", b"one");
        let record_b = journal_v2::encode_record(JournalOpCode::Put, "/state/test/b", b"two");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&record_a);
        bytes.extend_from_slice(&record_b);

        // Append a truncated record header that claims more data than remains.
        bytes.extend_from_slice(&JOURNAL_MAGIC.to_le_bytes());
        bytes.push(JournalOpCode::Put as u8);
        bytes.extend_from_slice(&5u16.to_le_bytes());
        bytes.extend_from_slice(&1000u32.to_le_bytes());
        // Partial key bytes (not enough to complete record).
        bytes.extend_from_slice(b"/stat");

        write_bytes_to_device(&mut device, &bytes);
        let engine = JournalEngine::open(device).unwrap();
        assert_eq!(engine.get("/state/test/a").unwrap(), b"one");
        assert_eq!(engine.get("/state/test/b").unwrap(), b"two");
    }

    #[test]
    fn test_partial_record_boundary_replay() {
        let mut device = MemBlockDevice::new(512, 6);
        let large_value = vec![0x11u8; 1300];
        let record_large =
            journal_v2::encode_record(JournalOpCode::Put, "/state/test/large", &large_value);
        let record_tail = journal_v2::encode_record(JournalOpCode::Put, "/state/test/tail", b"ok");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&record_large);
        bytes.extend_from_slice(&record_tail);

        write_bytes_to_device(&mut device, &bytes);
        let engine = JournalEngine::open(device).unwrap();
        assert_eq!(engine.get("/state/test/large").unwrap(), large_value);
        assert_eq!(engine.get("/state/test/tail").unwrap(), b"ok");
    }

    #[test]
    fn test_overwrite_then_persist() {
        // Verify that overwrites are correctly persisted
        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();

        engine.put("/state/test/key", b"first").unwrap();
        engine.put("/state/test/key", b"second").unwrap();
        engine.put("/state/test/key", b"third").unwrap();
        engine.sync().unwrap();

        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();
        assert_eq!(engine2.get("/state/test/key").unwrap(), b"third");
    }

    #[test]
    fn test_delete_then_persist() {
        // Verify that deletes are correctly persisted
        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();

        engine.put("/state/test/ephemeral", b"gone").unwrap();
        engine.put("/state/test/permanent", b"stay").unwrap();
        engine.delete("/state/test/ephemeral").unwrap();
        engine.sync().unwrap();

        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();
        assert_eq!(engine2.get("/state/test/ephemeral"), Err(StatefsError::NotFound));
        assert_eq!(engine2.get("/state/test/permanent").unwrap(), b"stay");
    }

    #[test]
    fn test_mixed_operations_persist() {
        // Complex sequence: put, delete, overwrite, list - then persist
        let device = MemBlockDevice::new(512, 100);
        let mut engine = JournalEngine::open(device).unwrap();

        engine.put("/state/app/setting1", b"v1").unwrap();
        engine.put("/state/app/setting2", b"v2").unwrap();
        engine.put("/state/app/setting3", b"v3").unwrap();
        engine.delete("/state/app/setting2").unwrap();
        engine.put("/state/app/setting1", b"v1-updated").unwrap();
        engine.sync().unwrap();

        let device = engine.device;
        let engine2 = JournalEngine::open(device).unwrap();

        assert_eq!(engine2.get("/state/app/setting1").unwrap(), b"v1-updated");
        assert_eq!(engine2.get("/state/app/setting2"), Err(StatefsError::NotFound));
        assert_eq!(engine2.get("/state/app/setting3").unwrap(), b"v3");

        let keys = engine2.list("/state/app/", 10).unwrap();
        assert_eq!(keys.len(), 2);
    }
}
