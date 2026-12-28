// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Host contract of what statefsd does after a mount (RFC-0139):
//! the lines and the audit record exactly as written, one per event; the
//! heal counts only after its readback; a clean mount says nothing.
//! Legacy images are built by hand (the engine writes container v3 only).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use statefs::{JournalEngine, LostIntervals, MountReport, SuperblockState};
use statefsd::after_mount::{
    after_mount, damage_audit_record, damage_found_line, healed_line, Healed,
};
use storage::{BlockDevice, MemBlockDevice};

#[path = "../../../../userspace/statefs/tests/common/legacy.rs"]
mod legacy;

const BS: usize = 512;
const BLOCKS: u64 = 64;

fn run(
    device: MemBlockDevice,
) -> (Healed, Vec<String>, Vec<String>, JournalEngine<MemBlockDevice>) {
    let mut engine = JournalEngine::open(device).expect("mount");
    let mut lost = LostIntervals::default();
    let (mut lines, mut audits) = (Vec::new(), Vec::new());
    let healed =
        after_mount(&mut engine, &mut lost, &mut |l| lines.push(l.to_string()), &mut |a| {
            audits.push(a.to_string())
        });
    (healed, lines, audits, engine)
}

/// Generation 2 in region B, three keys, the snapshot spans four blocks.
fn compacted() -> MemBlockDevice {
    let mut engine = JournalEngine::open(MemBlockDevice::new(BS, BLOCKS)).expect("open");
    engine.put("/state/boot/slot", b"A").expect("put");
    engine.put("/state/keystore/device.signing", &[0xD1; 64]).expect("put");
    engine.put("/state/test/wide", &[0x57; 1500]).expect("put");
    engine.compact_now().expect("compact");
    engine.into_device()
}

#[test]
fn lines_are_written_as_the_contract_says() {
    let report = MountReport {
        bad_blocks: 1,
        gaps: 2,
        lost_bytes: 984,
        repaired_keys: 3,
        exact: true,
        superblock: SuperblockState::PrimaryBad,
        ..MountReport::default()
    };
    assert_eq!(
        damage_found_line(&report),
        "statefsd: damage found (bad=1 gaps=2 lost=984 repaired=3 exact=1 sb=primary)"
    );
    assert_eq!(
        damage_audit_record(&report, true),
        "event=statefs.damage.v1 bad=1 gaps=2 lost=984 repaired=3 exact=1 sb=primary healed=1"
    );
    let report = MountReport { superblock: SuperblockState::SecondaryBad, ..report };
    assert!(damage_found_line(&report).ends_with("sb=secondary)"));
    let report = MountReport { exact: false, superblock: SuperblockState::Ok, ..report };
    assert!(damage_found_line(&report).ends_with("exact=0 sb=ok)"));
    assert!(damage_audit_record(&report, false).ends_with("sb=ok healed=0"));

    assert_eq!(healed_line(Healed::Nothing, false), None);
    assert_eq!(
        healed_line(Healed::Formatted, false).as_deref(),
        Some("statefsd: store formatted (v3)")
    );
    assert_eq!(
        healed_line(Healed::Migrated { from: 2, generation: 8 }, false).as_deref(),
        Some("statefsd: store migrated (v2 -> v3, gen=8)")
    );
    assert_eq!(
        healed_line(Healed::Rotated { generation: 4, entries: 41 }, true).as_deref(),
        Some("statefsd: damage healed (gen=4, entries=41)")
    );
    assert_eq!(
        healed_line(Healed::Superblock, true).as_deref(),
        Some("statefsd: damage healed (superblock)")
    );
    assert_eq!(
        healed_line(Healed::Failed, true).as_deref(),
        Some("statefsd: damage not healed (writes refused)")
    );
}

#[test]
fn clean_mount_says_nothing() {
    let (healed, lines, audits, engine) = run(compacted());
    assert_eq!(healed, Healed::Nothing);
    assert!(lines.is_empty() && audits.is_empty(), "{lines:?} {audits:?}");
    assert_eq!(engine.len(), 3);
}

#[test]
fn blank_disk_is_formatted_once() {
    let (healed, lines, audits, engine) = run(MemBlockDevice::new(BS, BLOCKS));
    assert_eq!(healed, Healed::Formatted);
    assert_eq!(lines, ["statefsd: store formatted (v3)"]);
    assert!(audits.is_empty(), "a fresh disk is not damage");
    // The second start says nothing.
    let (healed, lines, _, _) = run(engine.into_device());
    assert_eq!(healed, Healed::Nothing);
    assert!(lines.is_empty(), "{lines:?}");
}

#[test]
fn legacy_stores_are_migrated_once() {
    let entries: [(&str, &[u8]); 2] =
        [("/state/boot/slot", b"A"), ("/state/keystore/device.signing", &[0xD1; 64])];
    let images = [
        (
            legacy::legacy_v1_image(BS, BLOCKS, &entries),
            "statefsd: store migrated (v1 -> v3, gen=1)",
        ),
        (
            legacy::legacy_v2_image(BS, BLOCKS, 1, 7, &entries),
            "statefsd: store migrated (v2 -> v3, gen=8)",
        ),
    ];
    for (image, line) in images {
        let (healed, lines, audits, engine) = run(image);
        assert!(matches!(healed, Healed::Migrated { .. }), "{healed:?}");
        assert_eq!(lines, [line]);
        assert!(audits.is_empty());
        assert_eq!(engine.get("/state/boot/slot").expect("get"), b"A");
        let (healed, lines, _, engine) = run(engine.into_device());
        assert_eq!(healed, Healed::Nothing, "the second start migrates nothing");
        assert!(lines.is_empty(), "{lines:?}");
        assert_eq!(engine.len(), 2);
    }
}

#[test]
fn damaged_snapshot_and_superblock_are_found_and_healed() {
    // What the QEMU lane does: the primary superblock and a snapshot block.
    let mut device = compacted();
    let at = statefs::locate(&device).expect("locate");
    let snapshot_block = at.snapshot_block().expect("a block inside the snapshot");
    device.raw_block_mut(at.superblock_near).expect("block").fill(0xA5);
    device.raw_block_mut(snapshot_block).expect("block").fill(0xA5);

    let (healed, lines, audits, engine) = run(device);
    assert_eq!(healed, Healed::Rotated { generation: 3, entries: 3 });
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("statefsd: damage found (bad=1 gaps=1 lost="), "{lines:?}");
    assert!(lines[0].ends_with(" exact=1 sb=primary)"), "{lines:?}");
    assert_eq!(lines[1], "statefsd: damage healed (gen=3, entries=3)");
    assert_eq!(audits.len(), 1);
    assert!(audits[0].starts_with("event=statefs.damage.v1 bad=1 gaps=1 "), "{audits:?}");
    assert!(audits[0].ends_with(" exact=1 sb=primary healed=1"), "{audits:?}");
    // Nothing was lost, and the next start is quiet.
    assert_eq!(engine.get("/state/test/wide").expect("get"), [0x57u8; 1500]);
    assert_eq!(engine.get("/state/keystore/device.signing").expect("get"), [0xD1u8; 64]);
    let (healed, lines, audits, _) = run(engine.into_device());
    assert_eq!(healed, Healed::Nothing);
    assert!(lines.is_empty() && audits.is_empty(), "{lines:?}");
}

#[test]
fn one_superblock_copy_is_rewritten_without_a_rotation() {
    for (far, word) in [(false, "primary"), (true, "secondary")] {
        let mut device = compacted();
        let block = if far { BLOCKS - 1 } else { 0 };
        device.raw_block_mut(block).expect("block").fill(0);
        let (healed, lines, audits, engine) = run(device);
        assert_eq!(healed, Healed::Superblock);
        assert_eq!(
            lines,
            [
                format!(
                    "statefsd: damage found (bad=0 gaps=0 lost=0 repaired=0 exact=1 sb={word})"
                ),
                String::from("statefsd: damage healed (superblock)"),
            ]
        );
        assert_eq!(audits.len(), 1);
        assert_eq!(engine.generation(), 2);
    }
}

/// A device whose writes fail.
struct ReadOnly(MemBlockDevice);

impl BlockDevice for ReadOnly {
    fn block_size(&self) -> usize {
        self.0.block_size()
    }
    fn block_count(&self) -> u64 {
        self.0.block_count()
    }
    fn read_block(&self, block_idx: u64, buf: &mut [u8]) -> Result<(), storage::BlockError> {
        self.0.read_block(block_idx, buf)
    }
    fn write_block(&mut self, _: u64, _: &[u8]) -> Result<(), storage::BlockError> {
        Err(storage::BlockError::IoError)
    }
    fn sync(&mut self) -> Result<(), storage::BlockError> {
        Ok(())
    }
}

#[test]
fn test_reject_heal_that_cannot_write_is_not_called_healed() {
    let mut device = compacted();
    let at = statefs::locate(&device).expect("locate");
    device.raw_block_mut(at.active_first).expect("block").fill(0xA5);
    let mut engine = JournalEngine::open(ReadOnly(device)).expect("mount");
    let mut lost = LostIntervals::default();
    let (mut lines, mut audits) = (Vec::new(), Vec::new());
    let healed =
        after_mount(&mut engine, &mut lost, &mut |l| lines.push(l.to_string()), &mut |a| {
            audits.push(a.to_string())
        });
    assert_eq!(healed, Healed::Failed);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("statefsd: damage found ("));
    assert_eq!(lines[1], "statefsd: damage not healed (writes refused)");
    assert!(audits[0].ends_with(" healed=0"), "{audits:?}");
    // Reads go on; writes are refused.
    assert_eq!(engine.get("/state/boot/slot").expect("get"), b"A");
    assert!(engine.put("/state/boot/slot", b"B").is_err());
}
