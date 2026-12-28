// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fsck-statefs CLI contract (TASK-0026, RFC-0139): stable exit
//! codes (0 clean / 1 repaired, orphan or damage / 2 unrecoverable),
//! deterministic report lines, `--dry-run` never writes, `--repair` writes
//! back an image that re-fscks clean. Fixtures are images built via the
//! statefs engine API (container v3) or by hand (the layouts before it);
//! raw bytes only where the damage is the fixture.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage (deterministic, no randomness)

use std::path::PathBuf;
use std::process::Command;

use statefs::{JournalEngine, FSCK_BLOCK_SIZE};
use storage::{BlockDevice, MemBlockDevice};

#[path = "../../../userspace/statefs/tests/common/legacy.rs"]
mod legacy;

const BLOCKS: u64 = 64;
/// First block of region B on a 64-block device.
const REGION_B: usize = 32;

/// Serialize a device into flat image bytes.
fn dump(device: &MemBlockDevice) -> Vec<u8> {
    let mut out = Vec::with_capacity(FSCK_BLOCK_SIZE * device.block_count() as usize);
    let mut block = vec![0u8; FSCK_BLOCK_SIZE];
    for idx in 0..device.block_count() {
        device.read_block(idx, &mut block).expect("read");
        out.extend_from_slice(&block);
    }
    out
}

/// Write fixture bytes to a per-test file under the system temp dir.
fn fixture(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fsck-statefs-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write fixture");
    path
}

/// Run the fsck-statefs binary; returns (exit code, stdout).
fn run(args: &[&str]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_fsck-statefs"))
        .args(args)
        .output()
        .expect("run fsck-statefs");
    let code = output.status.code().expect("exit code");
    (code, String::from_utf8(output.stdout).expect("utf8 stdout"))
}

/// A container v3 store (generation 1) with two committed keys.
fn v1_image() -> MemBlockDevice {
    let mut engine =
        JournalEngine::open(MemBlockDevice::new(FSCK_BLOCK_SIZE, BLOCKS)).expect("open");
    engine.put("/state/test/keep", b"stable content").expect("put");
    engine.put("/state/boot/slot", b"A").expect("put");
    engine.sync().expect("sync");
    engine.into_device()
}

/// The same store ending in an orphaned transaction; returns (bytes, txn id).
fn orphan_image_bytes() -> (Vec<u8>, u64) {
    let mut engine = JournalEngine::open(v1_image()).expect("open");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/test/torn", b"never committed").expect("append");
    (dump(&engine.into_device()), txn)
}

/// The store after one compaction: generation 2, snapshot in region B.
fn compacted_image() -> MemBlockDevice {
    let mut engine = JournalEngine::open(v1_image()).expect("open");
    engine.compact_now().expect("compact");
    engine.into_device()
}

#[test]
fn clean_fresh_image_exits_0() {
    let path = fixture("clean-fresh.img", &dump(&v1_image()));
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 0, "stdout: {stdout}");
    assert!(stdout.contains("layout=v3 generation=1 records=3 entries=2"), "stdout: {stdout}");
    assert!(stdout.contains("outcome=Clean"), "stdout: {stdout}");
    assert!(!stdout.contains("damage:"), "stdout: {stdout}");
}

#[test]
fn clean_compacted_image_exits_0() {
    let path = fixture("clean-compacted.img", &dump(&compacted_image()));
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 0, "stdout: {stdout}");
    assert!(stdout.contains("layout=v3 generation=2 records=3 entries=2"), "stdout: {stdout}");
    assert!(stdout.contains("outcome=Clean"), "stdout: {stdout}");
}

#[test]
fn clean_legacy_images_exit_0_and_repair_migrates_only_when_asked() {
    let entries: [(&str, &[u8]); 2] =
        [("/state/boot/slot", b"A"), ("/state/test/keep", b"stable content")];
    let v1 = dump(&legacy::legacy_v1_image(FSCK_BLOCK_SIZE, BLOCKS, &entries));
    let path = fixture("legacy-v1.img", &v1);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 0, "stdout: {stdout}");
    assert!(stdout.contains("layout=v1 generation=0 records=2 entries=2"), "stdout: {stdout}");

    let v2 = dump(&legacy::legacy_v2_image(FSCK_BLOCK_SIZE, BLOCKS, 0, 1, &entries));
    let path = fixture("legacy-v2.img", &v2);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 0, "stdout: {stdout}");
    assert!(stdout.contains("layout=v2 generation=1 records=3 entries=2"), "stdout: {stdout}");
    // A clean legacy store is left as it is, with --repair too.
    let (code, _) = run(&["--repair", path.to_str().expect("path")]);
    assert_eq!(code, 0);
    assert_eq!(std::fs::read(&path).expect("read"), v2, "a clean store is not rewritten");
}

#[test]
fn orphan_reported_exit_1_without_writing() {
    let (bytes, txn) = orphan_image_bytes();
    let path = fixture("orphan-report.img", &bytes);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 1, "stdout: {stdout}");
    let orphan_line = format!("orphan txn {txn} (PREPARE/PAYLOAD without COMMIT/ABORT)");
    let plan_line = format!("would repair: append TXN_ABORT for txn {txn}");
    assert!(stdout.contains(&orphan_line), "stdout: {stdout}");
    assert!(stdout.contains(&plan_line), "stdout: {stdout}");
    assert_eq!(std::fs::read(&path).expect("read"), bytes, "no-repair run must not write");
}

#[test]
fn dry_run_with_repair_flag_never_writes() {
    let (bytes, txn) = orphan_image_bytes();
    let path = fixture("orphan-dry-run.img", &bytes);
    let (code, stdout) = run(&["--repair", "--dry-run", path.to_str().expect("path")]);
    assert_eq!(code, 1, "stdout: {stdout}");
    let plan_line = format!("would repair: append TXN_ABORT for txn {txn}");
    assert!(stdout.contains(&plan_line), "stdout: {stdout}");
    assert!(!stdout.contains("repaired: appended"), "stdout: {stdout}");
    assert_eq!(std::fs::read(&path).expect("read"), bytes, "--dry-run must not write");
}

#[test]
fn repair_exits_1_and_image_re_fscks_clean() {
    let (bytes, txn) = orphan_image_bytes();
    let path = fixture("orphan-repair.img", &bytes);
    let (code, stdout) = run(&["--repair", path.to_str().expect("path")]);
    assert_eq!(code, 1, "stdout: {stdout}");
    let repaired_line = format!("repaired: appended TXN_ABORT for txn {txn}");
    assert!(stdout.contains(&repaired_line), "stdout: {stdout}");
    assert_ne!(std::fs::read(&path).expect("read"), bytes, "repair writes the image back");

    // The repaired image replays clean: exit 0, orphan gone.
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 0, "stdout: {stdout}");
    assert!(stdout.contains("outcome=Clean"), "stdout: {stdout}");
    assert!(stdout.contains("orphans=0 anomalies=0"), "stdout: {stdout}");
}

#[test]
fn damaged_snapshot_block_exits_1_and_repair_heals() {
    let mut bytes = dump(&compacted_image());
    // The block that holds the whole snapshot of generation 2. Nothing was
    // appended behind it, and the block says so.
    bytes[REGION_B * FSCK_BLOCK_SIZE..(REGION_B + 1) * FSCK_BLOCK_SIZE].fill(0xA5);
    let path = fixture("bad-snapshot.img", &bytes);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 1, "stdout: {stdout}");
    // Both keys come back from the previous generation. The block was the
    // head block too: what was appended into it cannot be known.
    assert!(stdout.contains("layout=v3 generation=2 records=0 entries=2"), "stdout: {stdout}");
    assert!(stdout.contains("damage: bad=1 gaps=1 "), "stdout: {stdout}");
    assert!(stdout.contains(" repaired=2 exact=0 sb=ok"), "stdout: {stdout}");
    assert!(stdout.contains("would repair: rewrite into the other region"), "stdout: {stdout}");
    assert_eq!(std::fs::read(&path).expect("read"), bytes, "no-repair run must not write");

    let (code, stdout) = run(&["--repair", path.to_str().expect("path")]);
    assert_eq!(code, 1, "stdout: {stdout}");
    assert!(stdout.contains("repaired: rewrite into the other region"), "stdout: {stdout}");
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 0, "stdout: {stdout}");
    assert!(stdout.contains("layout=v3 generation=3 records=3 entries=2"), "stdout: {stdout}");
}

#[test]
fn damaged_block_inside_a_long_snapshot_is_repaired_exactly() {
    let mut engine = JournalEngine::open(v1_image()).expect("open");
    engine.put("/state/test/wide", &[0x57u8; 1500]).expect("put");
    engine.compact_now().expect("compact");
    let mut bytes = dump(&engine.into_device());
    // The snapshot spans four blocks; the first holds two whole records
    // and the start of the third.
    bytes[REGION_B * FSCK_BLOCK_SIZE..(REGION_B + 1) * FSCK_BLOCK_SIZE].fill(0xA5);
    let path = fixture("bad-long-snapshot.img", &bytes);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 1, "stdout: {stdout}");
    assert!(stdout.contains("generation=2 records=0 entries=3"), "stdout: {stdout}");
    assert!(stdout.contains(" repaired=3 exact=1 sb=ok"), "stdout: {stdout}");
}

#[test]
fn one_damaged_superblock_exits_1_and_repair_heals() {
    let mut bytes = dump(&compacted_image());
    // Damage the generation field; the primary copy's CRC no longer matches.
    bytes[8] ^= 0x01;
    let path = fixture("bad-superblock.img", &bytes);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 1, "stdout: {stdout}");
    assert!(stdout.contains("entries=2"), "a damaged copy is not an empty store: {stdout}");
    assert!(
        stdout.contains("damage: bad=0 gaps=0 lost=0 repaired=0 exact=1 sb=primary"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("would repair: rewrite the superblock pair"), "stdout: {stdout}");
    let (code, _) = run(&["--repair", path.to_str().expect("path")]);
    assert_eq!(code, 1);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 0, "stdout: {stdout}");
}

#[test]
fn test_reject_both_superblocks_damaged_exits_2() {
    let mut bytes = dump(&compacted_image());
    bytes[8] ^= 0x01;
    let far = (BLOCKS as usize - 1) * FSCK_BLOCK_SIZE;
    bytes[far + 8] ^= 0x01;
    let path = fixture("no-superblock.img", &bytes);
    for args in [vec![], vec!["--repair"]] {
        let mut args = args;
        args.push(path.to_str().expect("path"));
        let (code, stdout) = run(&args);
        assert_eq!(code, 2, "stdout: {stdout}");
        assert!(
            stdout.contains("unrecoverable at byte offset 0: invalid superblock"),
            "stdout: {stdout}"
        );
        assert_eq!(std::fs::read(&path).expect("read"), bytes, "a refused store is not written");
    }
}

#[test]
fn test_reject_legacy_store_without_its_superblock_exits_2() {
    let entries: [(&str, &[u8]); 1] = [("/state/test/keep", b"stable content")];
    let mut bytes = dump(&legacy::legacy_v2_image(FSCK_BLOCK_SIZE, BLOCKS, 1, 3, &entries));
    bytes[8] ^= 0x01;
    let path = fixture("legacy-no-superblock.img", &bytes);
    let (code, stdout) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 2, "stdout: {stdout}");
    assert!(stdout.contains("invalid superblock"), "stdout: {stdout}");
}

#[test]
fn test_reject_unaligned_image_length_exits_2() {
    let mut bytes = dump(&v1_image());
    bytes.truncate(bytes.len() - 100); // no longer a multiple of 512
    let path = fixture("unaligned.img", &bytes);
    let (code, _) = run(&[path.to_str().expect("path")]);
    assert_eq!(code, 2);
}

#[test]
fn test_reject_missing_file_and_bad_usage_exit_2() {
    let (code, _) = run(&["/nonexistent/fsck-statefs-test.img"]);
    assert_eq!(code, 2);
    let (code, _) = run(&["--bogus-flag", "whatever.img"]);
    assert_eq!(code, 2);
    let (code, _) = run(&[]);
    assert_eq!(code, 2);
}
