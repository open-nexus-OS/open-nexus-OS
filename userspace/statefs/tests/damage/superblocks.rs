// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The superblock pair (RFC-0139): either copy alone carries the
//! store, both gone refuses the mount without a write, a damaged copy is
//! never read as "an empty store", the newer copy wins after a cut between
//! the far and the near write.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage

use statefs::superblock::Superblock;
use statefs::{HealOutcome, JournalEngine, StatefsError, SuperblockState};
use storage::{BlockDevice, MemBlockDevice};

use crate::devices::{copy_of, SpyDevice};
use crate::{state_of, FaultDevice, Fixture, Form, BLOCKS, BS, FORMS};

fn copy_at(device: &MemBlockDevice, block: u64) -> Option<Superblock> {
    let mut buf = vec![0u8; device.block_size()];
    device.read_block(block, &mut buf).expect("read");
    Superblock::parse(&buf)
}

fn one_copy_gone(block: u64, expected: SuperblockState) {
    let fx = Fixture::build();
    for form in FORMS {
        let mut engine = fx.mount(block, form);
        let report = *engine.mount_report();
        assert_eq!(report.superblock, expected, "{form:?}");
        assert!(report.damaged() && report.exact, "{form:?}: {report:?}");
        assert_eq!(report.gaps, 0);
        assert_eq!(engine.generation(), 3);
        assert_eq!(state_of(&engine), fx.expected, "{form:?}");
        // No id is handed out while only one copy carries the limit; the
        // heal rewrites the pair without leaving the region.
        assert_eq!(engine.heal_now().expect("heal"), HealOutcome::SuperblockRepaired, "{form:?}");
        assert_eq!(engine.generation(), 3);
        let mut device = engine.into_device();
        device.unreadable.clear();
        let near = copy_at(&device.inner, 0).expect("near copy");
        assert_eq!(Some(near), copy_at(&device.inner, BLOCKS - 1), "{form:?}: the pair is equal");
        let engine = JournalEngine::open(device).expect("reopen");
        assert!(!engine.mount_report().damaged(), "{form:?}");
        assert_eq!(state_of(&engine), fx.expected);
    }
}

/// Test 9a.
#[test]
fn primary_superblock_damaged_mounts_from_secondary() {
    one_copy_gone(0, SuperblockState::PrimaryBad);
}

/// Test 9b.
#[test]
fn secondary_superblock_damaged_mounts_from_primary() {
    one_copy_gone(BLOCKS - 1, SuperblockState::SecondaryBad);
}

/// Test 10.
#[test]
fn test_reject_both_superblocks_damaged_refuses_mount() {
    let fx = Fixture::build();
    for form in FORMS {
        let mut device = FaultDevice::damaged(&fx.image, 0, form);
        device.damage(BLOCKS - 1, form);
        let writes = device.writes.clone();
        let refused = JournalEngine::open(device).err();
        // Two blocks that do not answer cannot be told from a device that
        // does not answer: that one case is an I/O error.
        let expected =
            if form == Form::ReadError { StatefsError::IoError } else { StatefsError::Corrupted };
        assert_eq!(refused, Some(expected), "{form:?}");
        assert_eq!(writes.get(), 0, "{form:?}: nothing is written to a store nobody describes");
    }
    // Mixed forms as well.
    let mut device = FaultDevice::damaged(&fx.image, 0, Form::ReadError);
    device.damage(BLOCKS - 1, Form::Garbage);
    assert_eq!(JournalEngine::open(device).err(), Some(StatefsError::Corrupted));
}

/// Test 11.
#[test]
fn test_reject_damaged_superblock_is_not_an_empty_store() {
    let fx = Fixture::build();
    for (block, form) in [(0, Form::Zeros), (BLOCKS - 1, Form::Zeros), (0, Form::Garbage)] {
        let engine = fx.mount(block, form);
        assert_eq!(engine.len(), fx.expected.len(), "block {block} {form:?}");
    }
    // A legacy v2 store has one copy: without it the store is refused,
    // never formatted.
    let entries: [(&str, &[u8]); 2] = [("/state/fix/a", b"one"), ("/state/fix/b", b"two")];
    for active in [0u8, 1] {
        for form in FORMS {
            let image = crate::legacy::legacy_v2_image(BS, 64, active, 5, &entries);
            let device = FaultDevice::damaged(&image, 0, form);
            let writes = device.writes.clone();
            let refused = JournalEngine::open(device).err();
            assert_eq!(refused, Some(StatefsError::Corrupted), "active {active} {form:?}");
            assert_eq!(writes.get(), 0);
        }
    }
}

/// Test 12: a cut between the far and the near write of a compaction.
#[test]
fn superblock_pair_newer_wins() {
    let fx = Fixture::build();
    let mut engine = JournalEngine::open(SpyDevice::new(copy_of(&fx.image))).expect("open");
    let stats = engine.compact_now().expect("compact");
    let spy = engine.into_device();
    let n = spy.log.len();
    assert_eq!((spy.log[n - 2].0, spy.log[n - 1].0), (BLOCKS - 1, 0), "far, then near");

    // Far written, near not: the far copy is newer and describes a
    // complete region.
    let image = spy.image_at(&fx.image, n - 1);
    assert_eq!(copy_at(&image, 0).expect("near").generation, 3);
    assert_eq!(copy_at(&image, BLOCKS - 1).expect("far").generation, stats.generation);
    let mut engine = JournalEngine::open(image).expect("mount");
    assert_eq!(engine.generation(), stats.generation);
    let report = *engine.mount_report();
    assert!(!report.damaged(), "an older copy is a cut, not damage: {report:?}");
    assert_eq!(state_of(&engine), fx.expected);
    assert_eq!(engine.heal_now().expect("heal"), HealOutcome::SuperblockRepaired);
    let device = engine.into_device();
    assert_eq!(copy_at(&device, 0), copy_at(&device, BLOCKS - 1));
    assert!(copy_at(&device, 0).is_some());

    // Snapshot written, neither copy: the old generation, whole.
    let image = spy.image_at(&fx.image, n - 2);
    let engine = JournalEngine::open(image).expect("mount");
    assert_eq!(engine.generation(), 3);
    assert!(!engine.mount_report().damaged());
    assert_eq!(state_of(&engine), fx.expected);
}

/// A far copy that names a region whose first block is of another
/// generation is not believed (a copy left behind by an older store).
#[test]
fn test_reject_superblock_copy_whose_region_is_not_its_own() {
    let fx = Fixture::build();
    let near = copy_at(&fx.image, 0).expect("near");
    // Forge a "newer" far copy that points at the inactive region, whose
    // blocks carry generation 2.
    let forged = Superblock { active: 1 - near.active, generation: 9, ..near };
    let mut image = copy_of(&fx.image);
    image.raw_block_mut(BLOCKS - 1).expect("block")[..forged.encode().len()]
        .copy_from_slice(&forged.encode());
    let engine = JournalEngine::open(image).expect("mount");
    assert_eq!(engine.generation(), 3, "the copy that describes its region wins");
    assert_eq!(state_of(&engine), fx.expected);
}
