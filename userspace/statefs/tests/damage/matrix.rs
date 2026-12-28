// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: One damaged block, every block, three forms (RFC-0139): the
//! mount never panics and never invents, a snapshot block is repaired
//! exactly from the previous generation, a block of appended records costs
//! only those records, the inactive region is invisible, and nothing is
//! restored without proof. Also: long runs of damage, healing, read bound.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage

use statefs::scan::MAX_DAMAGE_RUN_BLOCKS;
use statefs::{HealOutcome, JournalEngine, StatefsError, SuperblockState};
use storage::BlockDevice;

use crate::{state_of, Class, FaultDevice, Fixture, Form, BIG_KEY, BLOCKS, FORMS, P};

/// Test 1: 768 cases. A mount answers or refuses; whatever it shows was
/// once the key's value.
#[test]
fn any_single_block_damage_never_panics_and_never_invents() {
    let fx = Fixture::build();
    let mut cases = 0usize;
    let mut refused = 0usize;
    for block in 0..BLOCKS {
        for form in FORMS {
            cases += 1;
            let device = FaultDevice::damaged(&fx.image, block, form);
            let engine = match JournalEngine::open(device) {
                Ok(engine) => engine,
                Err(StatefsError::Corrupted) => {
                    refused += 1;
                    continue;
                }
                Err(other) => panic!("block {block} {form:?}: {other:?}"),
            };
            for (key, value) in state_of(&engine) {
                let once = fx.history.get(&key).is_some_and(|values| values.contains(&value));
                assert!(once, "block {block} {form:?}: {key} holds a value it never had");
            }
            // One damaged block never costs more than the model says.
            assert_eq!(state_of(&engine), fx.expected_after(block), "block {block} {form:?}");
        }
    }
    assert_eq!(cases, 768);
    assert_eq!(refused, 0, "one damaged block never refuses the mount");
}

/// Test 2: every block that holds only snapshot bytes.
#[test]
fn every_snapshot_block_is_repaired_exactly() {
    let fx = Fixture::build();
    let blocks = fx.blocks_of(Class::Snapshot);
    assert!(blocks.len() >= 40, "the snapshot spans many blocks: {}", blocks.len());
    for &block in &blocks {
        for form in FORMS {
            let mut engine = fx.mount(block, form);
            let report = *engine.mount_report();
            assert!(report.damaged(), "block {block} {form:?}");
            assert!(report.exact, "block {block} {form:?}: {report:?}");
            assert!(report.repaired_keys >= 1, "block {block} {form:?}");
            assert_eq!(report.gaps, 1);
            assert!(engine.lost_intervals().is_empty());
            assert_eq!(state_of(&engine), fx.expected, "block {block} {form:?}");
            // An exact repair continues the ids below the limit.
            assert!(!report.txn_jump);

            let healed = engine.heal_now().expect("heal");
            assert!(matches!(healed, HealOutcome::Rotated(_)), "block {block} {form:?}");
            let engine = JournalEngine::open(engine.into_device()).expect("reopen");
            assert!(!engine.mount_report().damaged(), "block {block} {form:?}: clean after heal");
            assert_eq!(engine.generation(), 4);
            assert_eq!(state_of(&engine), fx.expected);
        }
    }
}

/// Test 3: the block that opens the region (it holds the checkpoint).
#[test]
fn checkpoint_block_damaged_repairs_from_previous_generation() {
    let fx = Fixture::build();
    for form in FORMS {
        let engine = fx.mount(fx.at.active_first, form);
        let report = engine.mount_report();
        assert!(report.exact && report.repaired_keys >= 1, "{form:?}: {report:?}");
        assert_eq!(engine.generation(), 3);
        assert_eq!(state_of(&engine), fx.expected, "{form:?}");
    }
}

/// Test 4: the block in which the snapshot ends and the journal begins.
#[test]
fn snapshot_end_block_keeps_all_snapshot_keys() {
    let fx = Fixture::build();
    let blocks = fx.blocks_of(Class::SnapshotEnd);
    assert_eq!(blocks.len(), 1);
    let block = blocks[0];
    let (_, hi) = fx.stream_range(block).expect("an active block");
    assert!(fx.tail.iter().any(|op| op.start < hi), "appended records lie in the block");
    for form in FORMS {
        let engine = fx.mount(block, form);
        let state = state_of(&engine);
        // Every key of the snapshot is there (the tail deletes one later).
        for key in fx.snapshot_state.keys() {
            assert!(
                state.contains_key(key) || !fx.expected.contains_key(key),
                "{form:?}: snapshot key {key} is gone"
            );
        }
        assert_eq!(state, fx.expected_after(block), "{form:?}");
        assert_ne!(state, fx.expected, "{form:?}: the block's appended records are lost");
        let report = engine.mount_report();
        assert!(!report.exact, "{form:?}: appended records were lost");
        assert!(engine.lost_intervals().is_empty(), "{form:?}: the snapshot was proven");
        assert!(engine.needs_rotation());
    }
}

/// Test 5: blocks that hold only appended records, not the last one.
#[test]
fn every_tail_block_loses_only_its_records() {
    let fx = Fixture::build();
    let blocks = fx.blocks_of(Class::Tail);
    assert!(blocks.len() >= 3, "the tail spans several blocks: {}", blocks.len());
    for &block in &blocks {
        for form in FORMS {
            let engine = fx.mount(block, form);
            assert_eq!(state_of(&engine), fx.expected_after(block), "block {block} {form:?}");
            let report = engine.mount_report();
            assert!(report.txn_jump, "block {block} {form:?}: an id may lie in the block");
            if form == Form::Zeros && report.torn_tail {
                // Zeros with no whole record behind them read as a cut
                // append: nothing on the medium tells the two apart.
                assert!(!report.damaged(), "block {block}: {report:?}");
            } else {
                assert!(!report.exact && engine.needs_rotation(), "block {block} {form:?}");
            }
        }
    }
}

/// Test 6: the block that holds the write head.
#[test]
fn head_block_damaged_keeps_everything_before() {
    let fx = Fixture::build();
    let blocks = fx.blocks_of(Class::Head);
    assert_eq!(blocks.len(), 1);
    let block = blocks[0];
    for form in FORMS {
        let mut engine = fx.mount(block, form);
        assert_eq!(state_of(&engine), fx.expected_after(block), "{form:?}");
        let report = *engine.mount_report();
        if form == Form::Zeros {
            // A zeroed block is what an unwritten one looks like: the
            // journal ends there, as after a power cut.
            assert!(!report.tail_damage && !report.damaged(), "{form:?}: {report:?}");
            // A record that runs into it is a torn tail; a block that
            // opens with a record was, for all the medium says, never
            // written.
            assert_eq!(report.torn_tail, fx.record_crosses_into(block), "{report:?}");
            assert_eq!(report.txn_jump, report.torn_tail);
        } else {
            assert!(report.tail_damage && engine.needs_rotation(), "{form:?}: {report:?}");
            assert!(report.txn_jump, "{form:?}: an id may lie in what was cut");
        }
        // The store takes the next write either way.
        engine.put("/state/fix/after", b"written behind the damage").expect("put");
        let engine = JournalEngine::open(engine.into_device()).expect("reopen");
        assert_eq!(engine.get("/state/fix/after").expect("get"), b"written behind the damage");
        assert!(!engine.mount_report().damaged(), "{form:?}");
    }
}

/// Test 13: damage in the region that is not the active one.
#[test]
fn inactive_region_damage_is_invisible_on_a_clean_mount() {
    let fx = Fixture::build();
    let blocks = fx.blocks_of(Class::Inactive);
    assert_eq!(blocks.len() as u64, fx.at.region_blocks);
    for &block in &blocks {
        for form in FORMS {
            let engine = fx.mount(block, form);
            let report = engine.mount_report();
            assert!(!report.damaged() && report.exact, "block {block} {form:?}: {report:?}");
            assert_eq!(report.superblock, SuperblockState::Ok);
            assert!(!engine.needs_rotation());
            assert_eq!(state_of(&engine), fx.expected, "block {block} {form:?}");
        }
    }
    // Blocks of the active region behind the head are as invisible.
    for &block in &fx.blocks_of(Class::Unused) {
        let engine = fx.mount(block, Form::Garbage);
        assert!(!engine.mount_report().damaged(), "block {block}");
        assert_eq!(state_of(&engine), fx.expected, "block {block}");
    }
}

/// Test 14: the snapshot and the previous generation both damaged.
#[test]
fn snapshot_and_inactive_damage_restores_nothing_unproven() {
    let fx = Fixture::build();
    let mut missing_anywhere = 0usize;
    for &block in &fx.blocks_of(Class::Snapshot) {
        for (form, inactive) in [(Form::Garbage, 0u64), (Form::ReadError, 1), (Form::Zeros, 2)] {
            let mut device = FaultDevice::damaged(&fx.image, block, form);
            device.damage(fx.at.inactive_first + inactive, form);
            let mut engine = JournalEngine::open(device).expect("mount");
            let report = *engine.mount_report();
            assert!(!report.exact, "block {block} {form:?}: {report:?}");
            assert_eq!(report.repaired_keys, 0, "block {block} {form:?}");
            let lost = engine.lost_intervals().clone();
            assert!(!lost.is_empty() && !lost.overflow, "block {block} {form:?}");
            let state = state_of(&engine);
            // Nothing wrong, nothing invented; what is missing is named.
            for (key, value) in &state {
                assert_eq!(fx.expected.get(key), Some(value), "block {block} {form:?}: {key}");
            }
            for key in fx.expected.keys().filter(|key| !state.contains_key(*key)) {
                assert!(lost.may_have_lost(key), "block {block} {form:?}: {key} lost, unnamed");
                missing_anywhere += 1;
            }
            // The interval survives a second mount of the same medium, and
            // the heal: what was lost stays named for this boot's caller.
            assert!(matches!(engine.heal_now().expect("heal"), HealOutcome::Rotated(_)));
            assert_eq!(engine.lost_intervals(), &lost);
            assert_eq!(state_of(&engine), state);
        }
    }
    assert!(missing_anywhere > 0, "the gaps cost keys");
    // A key far from every gap is never called lost.
    let engine = fx.mount(fx.at.active_first + 30, Form::Garbage);
    assert!(!engine.lost_intervals().may_have_lost("/state/zzz/never-there"));
}

/// Test 25a: more bad blocks in a row than the walker crosses.
#[test]
fn damage_run_longer_than_bound_ends_journal_degraded() {
    let fx = Fixture::build();
    let first = fx.at.active_first + 3;
    let mut device = FaultDevice::new(crate::devices::copy_of(&fx.image));
    for block in first..first + MAX_DAMAGE_RUN_BLOCKS as u64 + 1 {
        device.damage(block, Form::Garbage);
    }
    let mut engine = JournalEngine::open(device).expect("the mount is not refused");
    let report = *engine.mount_report();
    assert!(report.run_exceeded && !report.exact && report.txn_jump, "{report:?}");
    assert_eq!(report.bad_blocks, MAX_DAMAGE_RUN_BLOCKS + 1);
    assert!(engine.needs_rotation());
    // The prefix is kept, and nothing is shown that the snapshot did not
    // hold: the appended records behind the run are out of reach.
    let state = state_of(&engine);
    let first_key = fx.snapshot_state.keys().next().expect("a key");
    assert!(state.contains_key(first_key), "the prefix is kept");
    for (key, value) in &state {
        assert_eq!(fx.snapshot_state.get(key), Some(value), "{key}");
    }
    assert!(!state.contains_key("/state/fix/n1"), "no record behind the run is applied");
    // Writes go on in the other region.
    engine.put("/state/fix/after", b"x").expect("put");
    let engine = JournalEngine::open(engine.into_device()).expect("reopen");
    assert!(!engine.mount_report().damaged());
    assert_eq!(engine.get("/state/fix/after").expect("get"), b"x");
}

/// Test 25b: two damaged blocks apart from each other.
#[test]
fn two_separate_damaged_blocks_two_gaps() {
    let fx = Fixture::build();
    let snapshot = fx.blocks_of(Class::Snapshot);
    let (a, b) = (snapshot[1], snapshot[snapshot.len() - 2]);
    assert!(b > a + 20, "the big value does not span both");
    let mut device = FaultDevice::damaged(&fx.image, a, Form::Garbage);
    device.damage(b, Form::ReadError);
    let engine = JournalEngine::open(device).expect("mount");
    let report = engine.mount_report();
    assert_eq!((report.gaps, report.bad_blocks), (2, 2), "{report:?}");
    assert!(report.exact);
    assert_eq!(state_of(&engine), fx.expected);
}

/// Test 26a: healing leaves the damaged region.
#[test]
fn heal_rotates_away_from_damage() {
    let fx = Fixture::build();
    let block = fx.at.active_first + 7;
    let mut engine = fx.mount(block, Form::ReadError);
    assert!(engine.needs_rotation());
    let HealOutcome::Rotated(stats) = engine.heal_now().expect("heal") else {
        panic!("expected a rotation");
    };
    assert_eq!(stats.generation, 4);
    assert!(engine.verify_last_compaction(&stats));
    assert!(!engine.needs_rotation());
    assert_eq!(engine.heal_now().expect("again"), HealOutcome::Clean);
    let at = statefs::locate(&engine.device().inner).expect("locate");
    assert_eq!(at.active_first, fx.at.inactive_first, "the store left the damaged region");
    assert_eq!(state_of(&engine), fx.expected);
}

/// Test 26b: a heal that cannot write.
#[test]
fn heal_failure_leaves_store_readable_and_refuses_writes() {
    let fx = Fixture::build();
    let mut device = FaultDevice::damaged(&fx.image, fx.at.active_first + 7, Form::Garbage);
    device.writes_fail = true;
    let mut engine = JournalEngine::open(device).expect("mount");
    assert_eq!(engine.heal_now(), Err(StatefsError::IoError));
    assert_eq!(engine.put("/state/fix/k00", b"refused"), Err(StatefsError::IoError));
    assert_eq!(engine.delete("/state/fix/k01"), Err(StatefsError::IoError));
    assert_eq!(engine.txn_begin(), Err(StatefsError::IoError));
    // Reads go on, and the refused writes are not in the state.
    assert_eq!(state_of(&engine), fx.expected);
    assert_eq!(engine.get(BIG_KEY).expect("get").len(), 9000);
    // The medium is what it was: a later mount finds the same damage.
    let mut device = engine.into_device();
    device.writes_fail = false;
    let mut engine = JournalEngine::open(device).expect("mount");
    assert!(engine.mount_report().exact);
    engine.put("/state/fix/k00", b"accepted").expect("put");
    assert_eq!(engine.generation(), 4);
}

/// Test 27: a clean mount reads its journal and a bounded look-ahead.
#[test]
fn clean_mount_reads_journal_plus_bounded_lookahead() {
    let fx = Fixture::build();
    let device = FaultDevice::new(crate::devices::copy_of(&fx.image));
    let engine = JournalEngine::open(device).expect("mount");
    assert!(!engine.mount_report().damaged());
    let journal_blocks = fx.at.head.div_ceil(P);
    let reads = engine.device().reads.get();
    assert!(
        reads <= journal_blocks + 2 + MAX_DAMAGE_RUN_BLOCKS + 1,
        "{reads} reads for {journal_blocks} journal blocks"
    );
    assert_eq!(engine.device().writes.get(), 0, "a clean mount writes nothing");
    assert_eq!(engine.device().block_count(), BLOCKS);
}
