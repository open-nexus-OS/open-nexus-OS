// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fsck-statefs outcome matrix (TASK-0026, RFC-0139): clean
//! container v3 stores and clean legacy v1/v2 images, orphan detection +
//! ABORT repair (the repaired journal re-replays clean), damage inside a
//! region reported and healed instead of refused, the two cases a mount
//! refuses (both superblocks gone, a checkpoint that contradicts its
//! superblock) -> Unrecoverable with a stable reason, torn-tail reporting,
//! and determinism. Fixtures are built via the engine API; raw bytes only
//! where the damage itself is the fixture.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage (deterministic, no randomness)

use statefs::journal_v2::{encode_checkpoint, encode_commit, encode_prepare, encode_record};
use statefs::superblock::{Superblock, SUPERBLOCK_LEN};
use statefs::{
    fsck, FsckOutcome, JournalEngine, JournalLayout, JournalOpCode, StatefsError, SuperblockState,
};
use storage::{BlockDevice, MemBlockDevice};

#[path = "common/legacy.rs"]
mod legacy;
#[path = "common/raw.rs"]
mod raw;

use raw::append_raw;

const BLOCK_SIZE: usize = 512;
const BLOCKS: u64 = 64;
/// Region A opens at block 1; its stream starts behind the 20-byte header.
const REGION_A_BYTE: usize = BLOCK_SIZE + 20;

/// A container v3 store of generation 1 (formatted by its first write) with
/// two committed keys in the journal.
fn fresh_image() -> MemBlockDevice {
    let device = MemBlockDevice::new(BLOCK_SIZE, BLOCKS);
    let mut engine = JournalEngine::open(device).expect("open");
    engine.put("/state/test/keep", b"stable content").expect("put");
    engine.put("/state/boot/slot", b"A").expect("put");
    engine.sync().expect("sync");
    engine.into_device()
}

/// The same two keys in the snapshot of generation 2 (region B).
fn compacted_image() -> MemBlockDevice {
    let mut engine = JournalEngine::open(fresh_image()).expect("open");
    engine.compact_now().expect("compact");
    engine.into_device()
}

/// A store whose tail holds an orphaned transaction (PREPARE + PAYLOAD
/// without COMMIT/ABORT) — built via the engine API, crash-style.
fn orphan_image() -> (MemBlockDevice, u64) {
    let mut engine = JournalEngine::open(fresh_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/torn", b"never committed").expect("append");
    (engine.into_device(), txn)
}

fn head_of(device: MemBlockDevice) -> (usize, MemBlockDevice) {
    let engine = JournalEngine::open(device).expect("open");
    (engine.journal_bytes(), engine.into_device())
}

/// Overwrite both superblock copies with `sb` (a valid, re-sealed pair).
fn write_pair(device: &mut MemBlockDevice, sb: &Superblock) {
    for block in [0, BLOCKS - 1] {
        device.raw_block_mut(block).expect("block")[..SUPERBLOCK_LEN].copy_from_slice(&sb.encode());
    }
}

fn superblock_of(device: &MemBlockDevice) -> Superblock {
    let mut buf = vec![0u8; BLOCK_SIZE];
    device.read_block(0, &mut buf).expect("read");
    Superblock::parse(&buf).expect("superblock")
}

#[test]
fn clean_fresh_store_is_clean() {
    let (report, device) = fsck(fresh_image(), false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!(report.layout, JournalLayout::V3);
    assert_eq!(report.generation, 1);
    assert_eq!(report.records, 3, "checkpoint + two puts");
    assert_eq!(report.entries, 2);
    assert!(report.orphan_txns.is_empty());
    assert_eq!(report.anomalies, 0);
    assert!(!report.tail_dirty);
    assert!(!report.mount.damaged());
    assert!(report.fault.is_none());
    assert!(device.is_some());
}

#[test]
fn clean_compacted_store_is_clean() {
    let (report, _) = fsck(compacted_image(), false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!(report.layout, JournalLayout::V3);
    assert_eq!(report.generation, 2);
    assert_eq!(report.records, 3);
    assert_eq!(report.entries, 2);
}

#[test]
fn clean_legacy_images_are_clean() {
    let entries: [(&str, &[u8]); 2] =
        [("/state/boot/slot", b"A"), ("/state/test/keep", b"stable content")];
    let (report, device) = fsck(legacy::legacy_v1_image(BLOCK_SIZE, BLOCKS, &entries), false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!((report.layout, report.generation), (JournalLayout::V1, 0));
    assert_eq!((report.records, report.entries), (2, 2));
    assert!(device.is_some());
    let (report, _) = fsck(legacy::legacy_v2_image(BLOCK_SIZE, BLOCKS, 0, 4, &entries), false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!((report.layout, report.generation), (JournalLayout::V2, 4));
    assert_eq!((report.records, report.entries), (3, 2));
}

#[test]
fn committed_txn_is_clean() {
    let mut engine = JournalEngine::open(fresh_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/a", b"alpha").expect("append");
    engine.txn_commit(txn).expect("commit");
    let (report, _) = fsck(engine.into_device(), false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!(report.entries, 3);
    assert!(report.orphan_txns.is_empty());
}

#[test]
fn fsck_report_is_deterministic() {
    let (image, _) = orphan_image();
    let (first, device) = fsck(image, false);
    let (second, _) = fsck(device.expect("device"), false);
    assert_eq!(first, second);
}

#[test]
fn orphan_detected_without_repair() {
    let (image, txn) = orphan_image();
    let (report, _) = fsck(image, false);
    assert_eq!(report.outcome, FsckOutcome::Repaired);
    assert_eq!(report.orphan_txns, vec![txn]);
    assert!(!report.repaired, "check-only must not claim a repair");
    assert!(!report.mount.damaged(), "an open transaction is not damage");
}

#[test]
fn orphan_repaired_and_journal_replays_clean() {
    let (image, txn) = orphan_image();
    let (report, device) = fsck(image, true);
    assert_eq!(report.outcome, FsckOutcome::Repaired);
    assert_eq!(report.orphan_txns, vec![txn]);
    assert!(report.repaired);
    // The repaired journal: clean on a second pass, committed data intact.
    let (again, device) = fsck(device.expect("device"), false);
    assert_eq!(again.outcome, FsckOutcome::Clean);
    assert!(again.orphan_txns.is_empty());
    let engine = JournalEngine::open(device.expect("device")).expect("open");
    assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
    assert_eq!(engine.get("/state/test/torn"), Err(StatefsError::NotFound));
    assert_eq!(engine.replay_orphans(), 0, "the ABORT retired the transaction");
}

#[test]
fn multiple_orphans_all_repaired_in_journal_order() {
    let mut engine = JournalEngine::open(fresh_image()).expect("open");
    let first = engine.txn_begin().expect("begin");
    let second = engine.txn_begin().expect("begin");
    engine.txn_append(second, "/state/test/x", b"x").expect("append");
    let (report, device) = fsck(engine.into_device(), true);
    assert_eq!(report.orphan_txns, vec![first, second]);
    assert!(report.repaired);
    let (again, _) = fsck(device.expect("device"), false);
    assert_eq!(again.outcome, FsckOutcome::Clean);
}

#[test]
fn orphan_in_legacy_store_is_repaired_by_the_migration() {
    let entries: [(&str, &[u8]); 1] = [("/state/test/keep", b"stable content")];
    let mut device = legacy::legacy_v1_image(BLOCK_SIZE, BLOCKS, &entries);
    // A PREPARE without COMMIT behind the one Put (raw: the legacy layout).
    let put_len = encode_record(JournalOpCode::Put, entries[0].0, entries[0].1).len();
    let prepare = encode_prepare(41);
    device.raw_block_mut(0).expect("block")[put_len..put_len + prepare.len()]
        .copy_from_slice(&prepare);
    let (report, device) = fsck(device, true);
    assert_eq!(report.layout, JournalLayout::V1);
    assert_eq!(report.orphan_txns, vec![41]);
    assert!(report.repaired, "nothing is appended to a legacy layout: it is migrated");
    let (again, device) = fsck(device.expect("device"), false);
    assert_eq!((again.outcome, again.layout), (FsckOutcome::Clean, JournalLayout::V3));
    let mut engine = JournalEngine::open(device.expect("device")).expect("open");
    assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
    // The orphan's id stays burned across the migration.
    assert!(engine.txn_begin().expect("begin") > 41);
}

#[test]
fn unknown_txn_commit_is_inert_anomaly_not_orphan() {
    let (head, mut device) = head_of(fresh_image());
    append_raw(&mut device, head, &encode_commit(999));
    let (report, _) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert!(report.orphan_txns.is_empty());
    assert_eq!(report.anomalies, 1);
}

#[test]
fn checkpoint_behind_the_first_record_is_ignored_and_counted() {
    let (head, mut device) = head_of(fresh_image());
    append_raw(&mut device, head, &encode_checkpoint(1, 0));
    let (report, device) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!(report.anomalies, 1);
    assert_eq!(report.mount.ignored_checkpoints, 1);
    // It does not clear the state (the legacy layouts did).
    assert_eq!(report.entries, 2);
    let engine = JournalEngine::open(device.expect("device")).expect("open");
    assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
}

#[test]
fn torn_tail_is_reported_dirty_not_fatal() {
    let (head, mut device) = head_of(fresh_image());
    // A PREPARE cut short (crash mid-append): replay ignores it.
    let prepare = encode_prepare(77);
    append_raw(&mut device, head, &prepare[..prepare.len() - 4]);
    let (report, _) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert!(report.tail_dirty);
    assert!(report.orphan_txns.is_empty());
    assert_eq!(report.records, 3);
    assert!(!report.mount.damaged());
}

/// F2 of the design: a torn tail in a region that was used before, with a
/// longer older journal behind it, is a torn tail — not damage. The blocks
/// behind it belong to another generation and end the walk.
#[test]
fn test_reject_torn_tail_in_reused_region_is_not_damage() {
    let mut engine = JournalEngine::open(MemBlockDevice::new(BLOCK_SIZE, BLOCKS)).expect("open");
    // Generation 1 fills several blocks of region A with valid records.
    for i in 0..12 {
        engine.put(&format!("/state/test/old{i:02}"), &[0x11u8; 300]).expect("put");
    }
    engine.compact_now().expect("to B");
    for i in 0..12 {
        engine.delete(&format!("/state/test/old{i:02}")).expect("delete");
    }
    engine.put("/state/test/keep", b"stable content").expect("put");
    // Generation 3 goes back into region A: one small block, the valid
    // records of generation 1 lie behind it.
    engine.compact_now().expect("to A");
    assert_eq!(engine.generation(), 3);
    let (head, mut device) = head_of(engine.into_device());
    let cut = encode_record(JournalOpCode::Put, "/state/test/cut", &[0x22u8; 200]);
    append_raw(&mut device, head, &cut[..cut.len() - 7]);

    let (report, device) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert!(report.tail_dirty);
    assert!(report.mount.torn_tail && !report.mount.tail_damage);
    assert_eq!(report.mount.gaps, 0);
    let engine = JournalEngine::open(device.expect("device")).expect("open");
    assert!(!engine.needs_rotation(), "a torn tail alone does not rotate");
    assert_eq!(engine.len(), 1);
    assert_eq!(engine.get("/state/test/old03"), Err(StatefsError::NotFound));
}

#[test]
fn mid_journal_damage_costs_only_its_record() {
    // Three more puts, each in a block of its own, so one can be damaged
    // with valid records before and behind it.
    let mut engine = JournalEngine::open(fresh_image()).expect("open");
    let before = engine.journal_bytes();
    engine.put("/state/test/x", &[0x31u8; 600]).expect("put");
    let middle = engine.journal_bytes();
    engine.put("/state/test/y", &[0x32u8; 600]).expect("put");
    engine.put("/state/test/z", &[0x33u8; 600]).expect("put");
    let mut device = engine.into_device();
    assert!(before < middle);
    // Flip a byte inside the second record: its CRC breaks.
    let at = middle + 40;
    let (block, byte) = (1 + at / 492, 20 + at % 492);
    device.raw_block_mut(block as u64).expect("block")[byte] ^= 0xFF;

    let (report, device) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Repaired, "damage is found, not refused");
    assert_eq!(report.mount.gaps, 1);
    assert!(!report.mount.exact);
    assert!(report.fault.is_none());
    assert!(!report.repaired);

    let (report, device) = fsck(device.expect("device"), true);
    assert!(report.repaired);
    let (again, device) = fsck(device.expect("device"), false);
    assert_eq!(again.outcome, FsckOutcome::Clean);
    assert_eq!(again.generation, 2, "the repair rotated away from the damage");
    let engine = JournalEngine::open(device.expect("device")).expect("open");
    assert_eq!(engine.get("/state/test/x").expect("get"), [0x31u8; 600]);
    assert_eq!(engine.get("/state/test/y"), Err(StatefsError::NotFound));
    assert_eq!(engine.get("/state/test/z").expect("get"), [0x33u8; 600]);
    assert_eq!(engine.get("/state/test/keep").expect("get"), b"stable content");
}

#[test]
fn corrupted_record_at_tail_is_discarded_residue_not_fatal() {
    let mut engine = JournalEngine::open(fresh_image()).expect("open");
    let head = engine.journal_bytes();
    engine.put("/state/test/last", b"last record").expect("put");
    let mut device = engine.into_device();
    device.raw_block_mut(1).expect("block")[20 + head + 20] ^= 0xFF;
    let (report, _) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert!(report.tail_dirty);
    assert_eq!(report.records, 3);
}

#[test]
fn one_superblock_copy_gone_is_found_and_repaired() {
    for (block, state) in
        [(0u64, SuperblockState::PrimaryBad), (BLOCKS - 1, SuperblockState::SecondaryBad)]
    {
        let mut device = compacted_image();
        device.raw_block_mut(block).expect("block").fill(0xA5);
        let (report, device) = fsck(device, false);
        assert_eq!(report.outcome, FsckOutcome::Repaired);
        assert_eq!(report.mount.superblock, state);
        assert_eq!(report.entries, 2, "a damaged superblock is not an empty store");
        let (report, device) = fsck(device.expect("device"), true);
        assert!(report.repaired);
        let (again, device) = fsck(device.expect("device"), false);
        assert_eq!(again.outcome, FsckOutcome::Clean);
        assert_eq!(again.mount.superblock, SuperblockState::Ok);
        let device = device.expect("device");
        let (mut near, mut far) = (vec![0u8; BLOCK_SIZE], vec![0u8; BLOCK_SIZE]);
        device.read_block(0, &mut near).expect("read");
        device.read_block(BLOCKS - 1, &mut far).expect("read");
        assert_eq!(near, far, "the pair is equal after the repair");
    }
}

#[test]
fn test_reject_both_superblocks_gone() {
    let mut device = compacted_image();
    device.raw_block_mut(0).expect("block").fill(0);
    device.raw_block_mut(BLOCKS - 1).expect("block").fill(0);
    let (report, device) = fsck(device, true);
    assert_eq!(report.outcome, FsckOutcome::Unrecoverable);
    let f = report.fault.expect("fault");
    assert_eq!((f.offset, f.reason), (0, "invalid superblock"));
    assert!(device.is_none(), "nothing is written to a store that cannot be described");
}

#[test]
fn test_reject_checkpoint_contradicts_superblock() {
    let mut device = fresh_image();
    let sb = superblock_of(&device);
    write_pair(&mut device, &Superblock { entries: sb.entries + 1, ..sb });
    let (report, device) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Unrecoverable);
    let f = report.fault.expect("fault");
    assert_eq!(f.offset, REGION_A_BYTE as u64);
    assert_eq!(f.reason, "checkpoint/superblock entry-count mismatch");
    assert!(device.is_none());
    // The engine refuses the same store.
    let mut device = fresh_image();
    write_pair(&mut device, &Superblock { entries: sb.entries + 1, ..sb });
    assert!(matches!(JournalEngine::open(device), Err(StatefsError::Corrupted)));
}

#[test]
fn test_reject_checkpoint_of_another_generation() {
    // The block headers say generation 1; the checkpoint record inside
    // says 9 (re-sealed with its own valid CRC).
    let mut device = fresh_image();
    let forged = encode_checkpoint(9, 0);
    device.raw_block_mut(1).expect("block")[20..20 + forged.len()].copy_from_slice(&forged);
    let (report, _) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Unrecoverable);
    assert_eq!(report.fault.expect("fault").reason, "checkpoint/superblock generation mismatch");
}

#[test]
fn unknown_opcode_mid_journal_is_a_gap_not_a_refusal() {
    let (head, mut device) = head_of(fresh_image());
    // A record with a valid CRC and an opcode replay does not know, filling
    // the rest of its block, then a valid Put at the start of the next one.
    let fill = 492 - head % 492 - 15 - "/state/test/x".len();
    let mut bad = encode_record(JournalOpCode::Put, "/state/test/x", &vec![0x44u8; fill]);
    bad[4] = 0x7F;
    let crc_at = bad.len() - 4;
    let crc = statefs::crc32c(&bad[..crc_at]);
    bad[crc_at..].copy_from_slice(&crc.to_le_bytes());
    let after_bad = append_raw(&mut device, head, &bad);
    assert_eq!(after_bad % 492, 0, "the next record opens a block");
    append_raw(&mut device, after_bad, &encode_record(JournalOpCode::Put, "/state/test/y", b"w"));

    let (report, device) = fsck(device, false);
    assert_eq!(report.outcome, FsckOutcome::Repaired);
    assert_eq!(report.mount.gaps, 1);
    let engine = JournalEngine::open(device.expect("device")).expect("open");
    assert_eq!(engine.get("/state/test/x"), Err(StatefsError::NotFound));
    assert_eq!(engine.get("/state/test/y").expect("get"), b"w");
}

// ============================================================================
// TASK-0027: sealed-value awareness (count, keyed verify, tamper report)
// ============================================================================

fn enc_ctx() -> statefs::enc::EncContext {
    let mut ctx = statefs::enc::EncContext::new([3u8; statefs::enc::SALT_LEN]);
    let key = statefs::enc::record_key_from_ikm(b"fsck-test-ikm", "app").unwrap();
    let class = ctx.add_class("app", &key).unwrap();
    ctx.enroll("/state/app/", class).unwrap();
    ctx
}

/// A store carrying two sealed values (written through the engine).
fn enc_image() -> MemBlockDevice {
    let mut engine = JournalEngine::open(fresh_image()).expect("open");
    engine.set_enc_context(enc_ctx());
    engine.put("/state/app/enc/a", b"alpha").expect("put");
    engine.put("/state/app/enc/b", b"beta").expect("put");
    engine.sync().expect("sync");
    engine.into_device()
}

#[test]
fn fsck_counts_sealed_values_and_verifies_with_key() {
    // Without a key: counted, not verified, still clean.
    let (report, device) = fsck(enc_image(), false);
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!(report.enc_records, 2);
    assert_eq!(report.enc_failures, 0);
    // With the key: verified clean.
    let ctx = enc_ctx();
    let (report, _) = statefs::fsck_with_enc(device.expect("device"), false, Some(&ctx));
    assert_eq!(report.outcome, FsckOutcome::Clean);
    assert_eq!(report.enc_records, 2);
    assert_eq!(report.enc_failures, 0);
}

#[test]
fn test_reject_fsck_reports_tampered_sealed_value() {
    let mut device = enc_image();
    // Locate the first sealed blob and flip a ciphertext byte, then repair
    // the record CRC (a disk attacker recomputes CRCs; only AEAD catches
    // the flip). Key "/state/app/enc/a" (16 bytes), plain Put layout; the
    // whole journal of this fixture lies in the first block of region A.
    let block = device.raw_block_mut(1).expect("block");
    let sealed_pos = block
        .windows(statefs::enc::SEALED_MAGIC.len())
        .position(|w| w == statefs::enc::SEALED_MAGIC)
        .expect("sealed value present");
    block[sealed_pos + statefs::enc::SEALED_OVERHEAD - 16] ^= 0x01;
    let key_len = "/state/app/enc/a".len();
    let rec_start = sealed_pos - key_len - 11;
    let value_len = u32::from_le_bytes([
        block[rec_start + 7],
        block[rec_start + 8],
        block[rec_start + 9],
        block[rec_start + 10],
    ]) as usize;
    let total = 15 + key_len + value_len;
    assert!(rec_start + total <= BLOCK_SIZE, "the record lies in one block");
    let crc = statefs::crc32c(&block[rec_start..rec_start + total - 4]);
    block[rec_start + total - 4..rec_start + total].copy_from_slice(&crc.to_le_bytes());
    // Keyless fsck cannot see it (CRC is valid) — keyed fsck reports it.
    let (report, device) = fsck(device, false);
    assert_eq!(report.enc_failures, 0);
    let ctx = enc_ctx();
    let (report, _) = statefs::fsck_with_enc(device.expect("device"), false, Some(&ctx));
    assert_eq!(report.enc_records, 2);
    assert_eq!(report.enc_failures, 1);
    // Report-only: structure stays clean, ciphertext is never rewritten
    // (the CLI maps enc failures to a nonzero exit).
    assert_eq!(report.outcome, FsckOutcome::Clean);
}
