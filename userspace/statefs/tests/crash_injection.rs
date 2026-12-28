// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: StateFS journal v2 crash-injection proof (TASK-0026): every
//! block-write prefix of a transaction must replay to EITHER the pre-txn
//! state OR the post-txn state — never a torn hybrid. Also proves the v1→v2
//! compaction upgrade, threshold-driven rotation, incremental replay after
//! compaction (op-count bounded, independent of lifetime writes), and the
//! documented reject/ignore contract for malformed v2 records.
//! Harness shape mirrors userspace/nxfs/tests/crash_injection.rs (SpyDevice).
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage (deterministic, no randomness)

use statefs::journal_v2::{
    encode_commit, encode_payload, encode_prepare, encode_record, JournalOpCode, MAX_OPEN_TXNS,
    MAX_TXN_CHUNK, MAX_TXN_KEYS,
};
use statefs::{CompactionConfig, HealOutcome, JournalEngine, StatefsError, StoreLayout};
use storage::{BlockDevice, BlockError, MemBlockDevice};

#[path = "common/devices.rs"]
mod devices;
#[path = "common/legacy.rs"]
mod legacy;
#[path = "common/raw.rs"]
mod raw;

use devices::{copy_of as snapshot, state_of as fingerprint, SpyDevice};
use raw::append_raw;

const BLOCK_SIZE: usize = 512;
const BLOCKS: u64 = 64;

/// Base image: a container v3 store (formatted by its first write) with
/// pre-existing committed state in the journal behind an empty snapshot.
fn base_image() -> MemBlockDevice {
    let device = MemBlockDevice::new(BLOCK_SIZE, BLOCKS);
    let mut engine = JournalEngine::open(device).expect("open");
    engine.put("/state/test/keep", b"stable content").expect("put");
    engine.put("/state/boot/slot", b"A").expect("put");
    engine.sync().expect("sync");
    engine.into_device()
}

// ============================================================================
// Host DoD: happy path / crash sim / multi-key both-or-neither
// ============================================================================

#[test]
fn txn_happy_path_visible_after_replay() {
    let mut engine = JournalEngine::open(base_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/a", b"alpha").expect("append");
    engine.txn_append(txn, "/state/test/b", b"beta").expect("append");
    engine.txn_commit(txn).expect("commit");
    // Visible immediately...
    assert_eq!(engine.get("/state/test/a").expect("get"), b"alpha");
    // ...and after a full replay.
    let reopened = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(reopened.get("/state/test/a").expect("get"), b"alpha");
    assert_eq!(reopened.get("/state/test/b").expect("get"), b"beta");
    assert_eq!(reopened.get("/state/test/keep").expect("get"), b"stable content");
}

#[test]
fn chunked_payloads_concatenate_in_order() {
    let mut engine = JournalEngine::open(base_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/big", b"part-one|").expect("append");
    engine.txn_append(txn, "/state/test/big", b"part-two").expect("append");
    engine.txn_commit(txn).expect("commit");
    let reopened = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(reopened.get("/state/test/big").expect("get"), b"part-one|part-two");
}

#[test]
fn prepared_without_commit_not_visible() {
    let mut engine = JournalEngine::open(base_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/torn", b"never committed").expect("append");
    // Crash: no COMMIT record. Replay must discard the prepared txn.
    let reopened = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(reopened.get("/state/test/torn"), Err(StatefsError::NotFound));
    assert_eq!(reopened.get("/state/test/keep").expect("get"), b"stable content");
    assert!(reopened.replay_orphans() > 0, "discarded txn is an observable orphan");
}

#[test]
fn txn_abort_discards_buffered_state() {
    let mut engine = JournalEngine::open(base_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/aborted", b"gone").expect("append");
    engine.txn_abort(txn).expect("abort");
    assert_eq!(engine.get("/state/test/aborted"), Err(StatefsError::NotFound));
    assert_eq!(engine.open_txns(), 0);
    let reopened = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(reopened.get("/state/test/aborted"), Err(StatefsError::NotFound));
}

/// Multi-key txn: both-or-neither across restart at EVERY record boundary
/// (block-write granularity, which subsumes record boundaries).
#[test]
fn multi_key_txn_both_or_neither_at_every_cut() {
    let base = base_image();
    let (pre_state, base) = fingerprint(base);

    // Run the txn fully on a spy to capture the write log + post state.
    let spy = SpyDevice::new(snapshot(&base));
    let mut engine = JournalEngine::open(spy).expect("open spy");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/boot/slot", b"B").expect("append");
    engine.txn_append(txn, "/state/boot/tries", b"\x03").expect("append");
    engine.txn_commit(txn).expect("commit");
    engine.sync_barrier().expect("sync");
    let spy = engine.into_device();
    let (post_state, _) = fingerprint(snapshot(&spy.inner));

    assert_ne!(pre_state, post_state);
    for cut in 0..=spy.log.len() {
        let (state, _) = fingerprint(spy.image_at(&base, cut));
        let is_pre = state == pre_state;
        let is_post = state == post_state;
        assert!(is_pre || is_post, "cut={cut}/{}: torn state visible: {state:?}", spy.log.len());
    }
}

/// RFC-0139: a put that spans several blocks is old or new at every cut,
/// and so is the store after the next write on top of the cut image.
#[test]
fn multi_block_put_is_old_or_new_at_every_cut() {
    let base = base_image();
    let (pre_state, base) = fingerprint(base);
    let mut engine = JournalEngine::open(SpyDevice::new(snapshot(&base))).expect("open spy");
    engine.put("/state/test/wide", &[0x5Au8; 3000]).expect("put");
    engine.sync().expect("sync");
    let spy = engine.into_device();
    let (post_state, _) = fingerprint(snapshot(&spy.inner));
    assert!(spy.log.len() >= 6, "the record spans several blocks");
    for cut in 0..=spy.log.len() {
        let (state, image) = fingerprint(spy.image_at(&base, cut));
        assert!(state == pre_state || state == post_state, "cut={cut}: torn state visible");
        // The store takes the next write whatever the cut left behind.
        let mut engine = JournalEngine::open(image).expect("open");
        engine.put("/state/test/next", b"after the cut").expect("put");
        let engine = JournalEngine::open(engine.into_device()).expect("reopen");
        assert_eq!(engine.get("/state/test/next").expect("get"), b"after the cut");
        assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
        assert!(!engine.mount_report().damaged(), "cut={cut}: a cut is not damage");
    }
}

/// RFC-0139: at every write prefix of a compaction a valid superblock copy
/// describes a complete region — the state is the same before, during and
/// after, and the cut image mounts without damage.
#[test]
fn compaction_keeps_the_state_at_every_cut() {
    let mut engine = JournalEngine::open(base_image()).expect("open");
    for round in 0..3u8 {
        engine.put("/state/test/churn", &[round; 700]).expect("put");
        engine.compact_now().expect("compact");
    }
    engine.put("/state/test/tail", b"appended behind the snapshot").expect("put");
    let (state, base) = fingerprint(engine.into_device());

    let mut engine = JournalEngine::open(SpyDevice::new(snapshot(&base))).expect("open spy");
    let stats = engine.compact_now().expect("compact");
    assert!(engine.verify_last_compaction(&stats));
    let spy = engine.into_device();
    // Snapshot blocks, then the far copy, then the near copy.
    let n = spy.log.len();
    assert_eq!(spy.log[n - 2].0, BLOCKS - 1, "the far superblock copy is written first");
    assert_eq!(spy.log[n - 1].0, 0, "the near copy is the last write");
    for cut in 0..=n {
        let engine = JournalEngine::open(spy.image_at(&base, cut)).expect("open");
        assert!(!engine.mount_report().damaged(), "cut={cut}: a cut is not damage");
        let expected_gen = if cut + 1 >= n { stats.generation } else { stats.generation - 1 };
        assert_eq!(engine.generation(), expected_gen, "cut={cut}");
        let (cut_state, _) = fingerprint(engine.into_device());
        assert_eq!(cut_state, state, "cut={cut}");
    }
}

#[test]
fn replay_is_idempotent() {
    let mut engine = JournalEngine::open(base_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/x", b"committed").expect("append");
    engine.txn_commit(txn).expect("commit");
    let orphan = engine.txn_begin().expect("begin orphan");
    engine.txn_append(orphan, "/state/test/y", b"torn").expect("append");
    let device = engine.into_device();

    let (state_a, device) = fingerprint(device);
    let (state_b, device) = fingerprint(device);
    assert_eq!(state_a, state_b, "same journal replayed twice = same state");

    // In-place reopen twice agrees as well.
    let mut engine = JournalEngine::open(device).expect("open");
    engine.reopen().expect("reopen");
    let scanned_first = engine.replayed_records();
    engine.reopen().expect("reopen twice");
    assert_eq!(engine.replayed_records(), scanned_first);
    assert_eq!(engine.get("/state/test/x").expect("get"), b"committed");
    assert_eq!(engine.get("/state/test/y"), Err(StatefsError::NotFound));
}

// ============================================================================
// Host DoD: v1 → v2 upgrade, compaction threshold, incremental replay
// ============================================================================

#[test]
fn legacy_journal_upgrade_compact_state_identical() {
    let entries: [(&str, &[u8]); 2] =
        [("/state/boot/slot", b"A"), ("/state/test/keep", b"stable content")];
    let images = [
        (legacy::legacy_v1_image(BLOCK_SIZE, BLOCKS, &entries), StoreLayout::LegacyV1, 0u32, 1u8),
        (legacy::legacy_v2_image(BLOCK_SIZE, BLOCKS, 1, 6, &entries), StoreLayout::LegacyV2, 6, 2),
    ];
    for (image, layout, generation, version) in images {
        // The stores that exist today are read as they are.
        let (pre_state, device) = fingerprint(image);
        assert_eq!(pre_state.len(), 2);
        let mut engine = JournalEngine::open(device).expect("open legacy");
        assert_eq!(engine.layout(), layout);
        assert_eq!(engine.generation(), generation);

        // The first mutation migrates: nothing is appended to a legacy layout.
        let healed = engine.heal_now().expect("migrate");
        let HealOutcome::Migrated { from, stats } = healed else {
            panic!("expected a migration, got {healed:?}");
        };
        assert_eq!(from, version);
        assert_eq!(stats.generation, generation + 1);
        assert_eq!(stats.entries, pre_state.len());
        assert_eq!(engine.layout(), StoreLayout::V3);
        assert!(engine.verify_last_compaction(&stats));

        // State identical right away and across a fresh replay.
        let (post_compact, device) = fingerprint(engine.into_device());
        assert_eq!(post_compact, pre_state);
        let mut engine = JournalEngine::open(device).expect("open v3");
        assert_eq!(engine.layout(), StoreLayout::V3);
        assert_eq!(engine.generation(), generation + 1);
        assert_eq!(engine.heal_now().expect("heal"), HealOutcome::Clean);

        // The migrated store keeps accepting writes and replaying clean.
        engine.put("/state/test/after", b"post-compact write").expect("put");
        let reopened = JournalEngine::open(engine.into_device()).expect("reopen");
        assert_eq!(reopened.get("/state/test/after").expect("get"), b"post-compact write");
        assert_eq!(reopened.get("/state/test/keep").expect("get"), b"stable content");
    }
}

#[test]
fn compaction_threshold_triggers_snapshot_rotate() {
    let mut engine = JournalEngine::open(MemBlockDevice::new(BLOCK_SIZE, BLOCKS)).expect("open");
    engine.set_compaction_config(CompactionConfig {
        min_journal_bytes: 512,
        ratio: 2,
        max_entries_per_cycle: 64,
        ..CompactionConfig::default()
    });
    // Below threshold: no cycle runs.
    engine.put("/state/test/hot", b"v0").expect("put");
    assert_eq!(engine.maybe_compact().expect("maybe"), None);

    // Overwrite churn = garbage; threshold must eventually fire.
    let mut fired = None;
    for i in 0..200 {
        let value = format!("value-{i}");
        engine.put("/state/test/hot", value.as_bytes()).expect("put");
        if let Some(stats) = engine.maybe_compact().expect("maybe") {
            fired = Some(stats);
            break;
        }
    }
    let stats = fired.expect("threshold fired");
    // Bounded cycle work is observable: one live entry + checkpoint.
    assert_eq!(stats.entries, 1);
    assert!(stats.bytes_written < 512, "snapshot is minimal, not lifetime-sized");
    assert!(engine.journal_bytes() == stats.bytes_written);

    // State intact after rotation + replay.
    let value = engine.get("/state/test/hot").expect("get");
    let reopened = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(reopened.get("/state/test/hot").expect("get"), value);
    assert_eq!(reopened.generation(), stats.generation);
}

#[test]
fn compaction_defers_while_txn_open() {
    let mut engine = JournalEngine::open(base_image()).expect("open");
    engine.set_compaction_config(CompactionConfig {
        min_journal_bytes: 1,
        ratio: 0,
        max_entries_per_cycle: 64,
        ..CompactionConfig::default()
    });
    let txn = engine.txn_begin().expect("begin");
    assert_eq!(engine.maybe_compact().expect("maybe"), None, "deferred: open txn");
    assert_eq!(engine.compact_now(), Err(StatefsError::IoError));
    engine.txn_abort(txn).expect("abort");
    assert!(engine.maybe_compact().expect("maybe").is_some(), "runs once txns are closed");
}

/// Incremental replay: records scanned at open is bounded by live state +
/// appends since the last compaction — independent of lifetime writes.
#[test]
fn incremental_replay_op_count_bounded() {
    fn scanned_after_cycles(cycles: usize) -> (usize, MemBlockDevice) {
        let mut engine =
            JournalEngine::open(MemBlockDevice::new(BLOCK_SIZE, BLOCKS)).expect("open");
        for i in 0..cycles {
            for j in 0..10 {
                let value = format!("cycle-{i}-{j}");
                engine.put("/state/test/a", value.as_bytes()).expect("put");
                engine.put("/state/test/b", value.as_bytes()).expect("put");
            }
            engine.compact_now().expect("compact");
        }
        let engine = JournalEngine::open(engine.into_device()).expect("reopen");
        (engine.replayed_records(), engine.into_device())
    }

    let (scanned_short, _) = scanned_after_cycles(3);
    let (scanned_long, device) = scanned_after_cycles(9);
    // 2 live entries + 1 checkpoint record, regardless of cycle count:
    // lifetime writes (60 vs 180 puts) do not appear in the replay cost, so
    // MAX_REPLAY_RECORDS is unreachable in normal operation.
    assert_eq!(scanned_short, 3);
    assert_eq!(scanned_long, 3);

    // And state is the last committed values.
    let engine = JournalEngine::open(device).expect("open");
    assert_eq!(engine.get("/state/test/a").expect("get"), b"cycle-8-9");
}

// ============================================================================
// Host DoD: test_reject_* negatives (documented reject/ignore contract)
// ============================================================================

/// Truncated PAYLOAD at the tail: replay stops at the torn record; committed
/// state before it is intact; the open txn is discarded. No panic.
#[test]
fn test_reject_truncated_payload_tail() {
    let engine = JournalEngine::open(base_image()).expect("open");
    let head = engine.journal_bytes();
    let mut device = engine.into_device();
    let prepare = encode_prepare(500);
    let payload = encode_payload(500, "/state/test/torn", b"payload-bytes").expect("encode");
    let head = append_raw(&mut device, head, &prepare);
    // Cut the PAYLOAD record short at every possible boundary.
    for cut in 1..payload.len() {
        let mut image = snapshot(&device);
        append_raw(&mut image, head, &payload[..cut]);
        let engine = JournalEngine::open(image).expect("open");
        assert_eq!(engine.get("/state/test/torn"), Err(StatefsError::NotFound), "cut={cut}");
        assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
    }
}

/// COMMIT for a transaction that was never prepared: deterministically
/// ignored (orphan), replay continues, later records still apply.
#[test]
fn test_reject_unknown_txn_commit_ignored() {
    let engine = JournalEngine::open(base_image()).expect("open");
    let head = engine.journal_bytes();
    let mut device = engine.into_device();
    let head = append_raw(&mut device, head, &encode_commit(999));
    let follow = encode_record(JournalOpCode::Put, "/state/test/after", b"still applies");
    append_raw(&mut device, head, &follow);

    let engine = JournalEngine::open(device).expect("open");
    assert!(engine.replay_orphans() > 0, "unknown COMMIT counts as orphan");
    assert_eq!(engine.get("/state/test/after").expect("get"), b"still applies");
    assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
}

/// PAYLOAD whose value claims a chunk larger than MAX_TXN_CHUNK: structurally
/// invalid shape — replay stops there (v1 stop-at-first-corruption rule);
/// everything before is intact. The writer API refuses to produce it.
#[test]
fn test_reject_oversized_chunk_record() {
    assert_eq!(
        encode_payload(1, "/state/test/k", &vec![0u8; MAX_TXN_CHUNK + 1]),
        Err(StatefsError::ValueTooLarge)
    );

    let engine = JournalEngine::open(base_image()).expect("open");
    let head = engine.journal_bytes();
    let mut device = engine.into_device();
    // Hand-build the forbidden record: txn_id ++ oversized chunk.
    let mut value = 7u64.to_le_bytes().to_vec();
    value.extend_from_slice(&vec![0xAB; MAX_TXN_CHUNK + 1]);
    let bad = encode_record(JournalOpCode::TxnPayload, "/state/test/k", &value);
    let head = append_raw(&mut device, head, &encode_prepare(7));
    let head = append_raw(&mut device, head, &bad);
    append_raw(&mut device, head, &encode_commit(7));

    let engine = JournalEngine::open(device).expect("open");
    assert_eq!(engine.get("/state/test/k"), Err(StatefsError::NotFound));
    assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
}

/// Writer-side caps are hard errors; the store stays consistent.
#[test]
fn test_reject_txn_caps_writer_side() {
    let mut engine = JournalEngine::open(MemBlockDevice::new(BLOCK_SIZE, 4096)).expect("open");
    // Open-txn count cap.
    let ids: Vec<u64> = (0..MAX_OPEN_TXNS).map(|_| engine.txn_begin().expect("begin")).collect();
    assert_eq!(engine.txn_begin(), Err(StatefsError::IoError));
    for id in ids {
        engine.txn_abort(id).expect("abort");
    }
    // Per-txn key cap.
    let txn = engine.txn_begin().expect("begin");
    for i in 0..MAX_TXN_KEYS {
        let key = format!("/state/test/cap{i}");
        engine.txn_append(txn, &key, b"x").expect("append");
    }
    assert_eq!(
        engine.txn_append(txn, "/state/test/overflow", b"x"),
        Err(StatefsError::ValueTooLarge)
    );
    // Unknown txn id.
    assert_eq!(engine.txn_append(4242, "/state/test/k", b"x"), Err(StatefsError::NotFound));
    assert_eq!(engine.txn_commit(4242), Err(StatefsError::NotFound));
    assert_eq!(engine.txn_abort(4242), Err(StatefsError::NotFound));
    // The capped txn still commits its accepted entries atomically.
    engine.txn_commit(txn).expect("commit");
    let reopened = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(reopened.get("/state/test/cap0").expect("get"), b"x");
    assert_eq!(reopened.get("/state/test/overflow"), Err(StatefsError::NotFound));
}

/// Replay-side cap violation (a journal only a buggy/hostile writer could
/// produce): the transaction is poisoned — nothing of it applies, replay
/// continues, no panic.
#[test]
fn test_reject_txn_buffer_cap_replay_poisons() {
    let mut engine = JournalEngine::open(MemBlockDevice::new(BLOCK_SIZE, 4096)).expect("open");
    engine.put("/state/test/keep", b"stable content").expect("put");
    let head = engine.journal_bytes();
    let mut device = engine.into_device();
    // PREPARE + one key too many + COMMIT.
    let mut head = append_raw(&mut device, head, &encode_prepare(11));
    for i in 0..=MAX_TXN_KEYS {
        let key = format!("/state/test/poison{i}");
        let record = encode_payload(11, &key, b"x").expect("encode");
        head = append_raw(&mut device, head, &record);
    }
    let head_after = append_raw(&mut device, head, &encode_commit(11));
    let follow = encode_record(JournalOpCode::Put, "/state/test/after", b"applies");
    append_raw(&mut device, head_after, &follow);

    let engine = JournalEngine::open(device).expect("open");
    assert!(engine.replay_orphans() > 0);
    for i in 0..=MAX_TXN_KEYS {
        let key = format!("/state/test/poison{i}");
        assert_eq!(engine.get(&key), Err(StatefsError::NotFound), "poisoned txn never applies");
    }
    assert_eq!(engine.get("/state/test/after").expect("get"), b"applies");
    assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
}

/// Wraps a device and, once armed, corrupts every read of one target block
/// — models a device that acked writes but persisted garbage, exactly what
/// the post-compaction readback verify exists to catch (no-fake-green).
struct TamperDevice {
    inner: MemBlockDevice,
    tamper_block: std::rc::Rc<core::cell::Cell<Option<u64>>>,
}

impl BlockDevice for TamperDevice {
    fn block_size(&self) -> usize {
        self.inner.block_size()
    }
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }
    fn read_block(&self, block_idx: u64, buf: &mut [u8]) -> Result<(), BlockError> {
        self.inner.read_block(block_idx, buf)?;
        if self.tamper_block.get() == Some(block_idx) {
            buf[0] ^= 0xFF;
        }
        Ok(())
    }
    fn write_block(&mut self, block_idx: u64, buf: &[u8]) -> Result<(), BlockError> {
        self.inner.write_block(block_idx, buf)
    }
    fn sync(&mut self) -> Result<(), BlockError> {
        self.inner.sync()
    }
}

#[test]
fn test_reject_compaction_verify_detects_tampered_readback() {
    let tamper = std::rc::Rc::new(core::cell::Cell::new(None));
    let device = TamperDevice {
        inner: MemBlockDevice::new(BLOCK_SIZE, BLOCKS),
        tamper_block: tamper.clone(),
    };
    let mut engine = JournalEngine::open(device).expect("open");
    engine.set_compaction_config(CompactionConfig {
        min_journal_bytes: 1024,
        ratio: 2,
        max_entries_per_cycle: 128,
        ..CompactionConfig::default()
    });
    for round in 0..50u8 {
        engine.put("/state/test/churn", &[round; 64]).expect("churn put");
    }
    let stats = engine.maybe_compact().expect("compact").expect("cycle ran");
    // Clean readback: the cycle verifies.
    assert!(engine.verify_last_compaction(&stats));
    // Wrong stats must never verify (generation or entry-count drift).
    let mut wrong = stats;
    wrong.entries += 1;
    assert!(!engine.verify_last_compaction(&wrong));
    // Tampered snapshot readback (first block of the fresh region: the
    // first write formatted region A, so this cycle went into region B,
    // which opens at block 32 of a 64-block device): the done marker must
    // be withheld.
    assert_eq!(stats.generation, 2);
    tamper.set(Some(BLOCKS / 2));
    assert!(!engine.verify_last_compaction(&stats));
    // And a tampered readback of either superblock copy fails as well.
    tamper.set(Some(0));
    assert!(!engine.verify_last_compaction(&stats));
    tamper.set(Some(BLOCKS - 1));
    assert!(!engine.verify_last_compaction(&stats));
    tamper.set(None);
    assert!(engine.verify_last_compaction(&stats));
}
