// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What replay may never do behind damage (RFC-0139): apply half
//! a transaction, apply a record of another generation, of a crashed
//! write or one that lies inside a value, hand out a transaction id twice,
//! or take a device that does not answer for a damaged one. And the fact
//! `CHECKPOINT` rests on: two puts share a block, two regions do not.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage

use statefs::frame::{BlockHeader, BLOCK_HEADER_LEN};
use statefs::journal_v2::encode_record;
use statefs::superblock::Superblock;
use statefs::{CompactionConfig, JournalEngine, JournalOpCode, StatefsError};
use storage::{BlockDevice, MemBlockDevice};

use crate::devices::copy_of;
use crate::{state_of, Class, FaultDevice, Fixture, Form, Kind, BS, FORMS, GHOST_KEY, P};

const SMALL: u64 = 64;
const FORGED_KEY: &str = "/state/keystore/forged";

fn fresh() -> JournalEngine<MemBlockDevice> {
    JournalEngine::open(MemBlockDevice::new(BS, SMALL)).expect("open")
}

fn header_at(device: &MemBlockDevice, block: u64) -> Option<BlockHeader> {
    let mut buf = vec![0u8; device.block_size()];
    device.read_block(block, &mut buf).expect("read");
    BlockHeader::parse(&buf)
}

fn pair(device: &MemBlockDevice) -> (Superblock, Superblock) {
    let mut buf = vec![0u8; device.block_size()];
    device.read_block(0, &mut buf).expect("read");
    let near = Superblock::parse(&buf).expect("near copy");
    device.read_block(device.block_count() - 1, &mut buf).expect("read");
    (near, Superblock::parse(&buf).expect("far copy"))
}

/// Test 7: a block of the committed two-key transaction is damaged.
#[test]
fn gap_inside_transaction_drops_the_whole_transaction() {
    let fx = Fixture::build();
    let committed = fx
        .tail
        .iter()
        .find_map(|op| match op.kind {
            Kind::Commit(id) => Some(id),
            _ => None,
        })
        .expect("a committed transaction");
    let payloads: Vec<_> = fx
        .tail
        .iter()
        .filter(|op| matches!(&op.kind, Kind::Payload(id, ..) if *id == committed))
        .collect();
    assert_eq!(payloads.len(), 2);
    let key5 = crate::key(5);
    for payload in payloads {
        // The block in which this PAYLOAD ends.
        let block = fx.at.active_first + ((payload.end - 1) / P) as u64;
        for form in FORMS {
            let engine = fx.mount(block, form);
            assert_eq!(engine.get(&key5).expect("get"), fx.snapshot_state[&key5], "{form:?}");
            assert_eq!(engine.get("/state/fix/n3"), Err(StatefsError::NotFound), "{form:?}");
            assert_eq!(state_of(&engine), fx.expected_after(block), "{form:?}");
        }
    }
}

/// Test 8: PREPARE, PAYLOADs and COMMIT are whole, an unrelated block in
/// between is damaged — a PAYLOAD may have been in it.
#[test]
fn test_reject_commit_after_gap_is_ignored() {
    let mut engine = fresh();
    engine.put("/state/t/base", b"base").expect("put");
    let txn = engine.txn_begin().expect("begin");
    engine.txn_append(txn, "/state/t/one", b"first half").expect("append");
    let from = engine.journal_bytes();
    for i in 0..3 {
        engine.put(&format!("/state/t/unrelated{i}"), &[0x40 + i as u8; 600]).expect("put");
    }
    let to = engine.journal_bytes();
    engine.txn_append(txn, "/state/t/two", b"second half").expect("append");
    engine.txn_commit(txn).expect("commit");
    engine.put("/state/t/later", b"later").expect("put");
    assert_eq!(engine.get("/state/t/one").expect("get"), b"first half");
    let image = engine.into_device();

    // A block that holds bytes of the unrelated puts only.
    let index = from.div_ceil(P);
    assert!((index + 1) * P <= to, "a block lies inside the unrelated records");
    for form in FORMS {
        let engine = JournalEngine::open(FaultDevice::damaged(&image, 1 + index as u64, form))
            .expect("mount");
        assert_eq!(engine.mount_report().gaps, 1, "{form:?}");
        assert_eq!(engine.get("/state/t/one"), Err(StatefsError::NotFound), "{form:?}");
        assert_eq!(engine.get("/state/t/two"), Err(StatefsError::NotFound), "{form:?}");
        // Records outside any transaction behind the gap still apply.
        assert_eq!(engine.get("/state/t/later").expect("get"), b"later", "{form:?}");
        assert_eq!(engine.get("/state/t/base").expect("get"), b"base", "{form:?}");
    }
}

/// Test 15: valid records of generation 1 lie behind the head of
/// generation 3 in the same region.
#[test]
fn test_reject_stale_generation_records_never_replayed() {
    let fx = Fixture::build();
    let head_block = fx.blocks_of(Class::Head)[0];
    let stale: Vec<_> = (head_block + 1..head_block + 6)
        .filter_map(|block| header_at(&fx.image, block))
        .filter(|header| header.generation == 1 && header.first_rec != statefs::frame::NO_RECORD)
        .collect();
    assert!(!stale.is_empty(), "blocks of generation 1 that name a record lie behind the head");
    for form in FORMS {
        let engine = fx.mount(head_block, form);
        assert_eq!(engine.get(GHOST_KEY), Err(StatefsError::NotFound), "{form:?}");
        assert_eq!(state_of(&engine), fx.expected_after(head_block), "{form:?}");
    }
    // The same with the block in front of the head damaged as well.
    let mut device = FaultDevice::damaged(&fx.image, head_block, Form::Garbage);
    device.damage(head_block - 1, Form::Garbage);
    let engine = JournalEngine::open(device).expect("mount");
    // Generation 1 wrote versions 0 and 1 of these keys; the snapshot of
    // generation 3 holds version 2 or later.
    for i in 0..10 {
        let value = engine.get(&crate::key(i)).expect("a snapshot key");
        assert!(value[0] >= 2, "key {i} went back to version {}", value[0]);
    }
    assert_eq!(engine.get(GHOST_KEY), Err(StatefsError::NotFound));
}

/// Test 16: a block of this generation behind the head (an append whose
/// earlier blocks never landed) is gone before the next append lands.
#[test]
fn test_reject_same_generation_residue_beyond_head_is_scrubbed() {
    for distance in [1u64, 5, 16] {
        let mut engine = fresh();
        engine.put("/state/t/a", b"alpha").expect("put");
        let head_block = 1 + (engine.journal_bytes() / P) as u64;
        let mut image = engine.into_device();
        // Residue: a live block of generation 1 that names a record.
        let residue = head_block + distance;
        let record = encode_record(JournalOpCode::Put, FORGED_KEY, b"residue");
        let block = image.raw_block_mut(residue).expect("block");
        let header = BlockHeader { generation: 1, index: (residue - 1) as u32, first_rec: 0 };
        header.encode_into(block);
        block[BLOCK_HEADER_LEN..BLOCK_HEADER_LEN + record.len()].copy_from_slice(&record);

        let mut engine = JournalEngine::open(image).expect("mount");
        assert_eq!(engine.get(FORGED_KEY), Err(StatefsError::NotFound), "distance {distance}");
        engine.put("/state/t/b", b"beta").expect("put");
        let device = engine.into_device();
        let mut buf = vec![0u8; BS];
        device.read_block(residue, &mut buf).expect("read");
        assert!(buf.iter().all(|&b| b == 0), "distance {distance}: the residue is cleared");

        // A later cut at the head finds nothing behind it.
        let mut cut = copy_of(&device);
        let at = statefs::locate(&cut).expect("locate");
        let torn = encode_record(JournalOpCode::Put, "/state/t/torn", &[7u8; 900]);
        crate::raw::append_raw(&mut cut, at.head, &torn[..torn.len() - 500]);
        let engine = JournalEngine::open(cut).expect("mount");
        assert_eq!(engine.get(FORGED_KEY), Err(StatefsError::NotFound));
        assert_eq!(engine.len(), 2);
    }
}

/// Test 17: a compaction that wrote its snapshot and was cut before the
/// superblock leaves blocks of the NEXT generation in the target region.
#[test]
fn test_reject_crashed_compaction_residue_in_target() {
    let mut engine = fresh();
    for i in 0..12 {
        engine.put(&format!("/state/t/k{i:02}"), &[i as u8; 400]).expect("put");
    }
    engine.sync().expect("sync");
    let before = engine.into_device();
    // The compaction, run on a copy; only its region blocks land.
    let mut done = JournalEngine::open(copy_of(&before)).expect("open");
    done.compact_now().expect("compact");
    let done = done.into_device();
    let target = statefs::locate(&done).expect("locate");
    assert_eq!(target.generation, 2);
    let mut crashed = copy_of(&before);
    let mut buf = vec![0u8; BS];
    for block in target.active_first..target.active_first + target.region_blocks {
        done.read_block(block, &mut buf).expect("read");
        crashed.write_block(block, &buf).expect("write");
    }

    // The store is still generation 1. It shrinks, then compacts into the
    // same region under the same generation number.
    let mut engine = JournalEngine::open(crashed).expect("mount");
    assert_eq!(engine.generation(), 1);
    assert!(!engine.mount_report().damaged());
    for i in 1..12 {
        engine.delete(&format!("/state/t/k{i:02}")).expect("delete");
    }
    let stats = engine.compact_now().expect("compact");
    assert_eq!(stats.generation, 2);
    assert!(engine.verify_last_compaction(&stats));
    let live_behind = |device: &MemBlockDevice, head: usize| {
        let first = head.div_ceil(P) as u64;
        (first..first + 17)
            .filter(|index| *index < target.region_blocks)
            .filter_map(|index| header_at(device, target.active_first + index))
            .filter(|header| header.generation >= 2)
            .count()
    };
    assert_eq!(live_behind(engine.device(), engine.journal_bytes()), 0);
    // And the window moves with the head.
    for round in 0..6u8 {
        engine.put("/state/t/grow", &[round; 700]).expect("put");
        assert_eq!(live_behind(engine.device(), engine.journal_bytes()), 0, "round {round}");
    }
    let engine = JournalEngine::open(engine.into_device()).expect("reopen");
    assert_eq!(engine.len(), 2);
    assert_eq!(engine.get("/state/t/k03"), Err(StatefsError::NotFound));
}

/// Test 18: a value that is itself a run of complete, valid records.
#[test]
fn test_reject_record_embedded_in_value_is_never_replayed() {
    let forged = encode_record(JournalOpCode::Put, FORGED_KEY, b"forged device key");
    let mut value = Vec::new();
    while value.len() < 2400 {
        value.extend_from_slice(&forged);
    }
    // Every alignment of the forged run against the block grid.
    for lead in 0..forged.len() {
        let mut engine = fresh();
        engine.put("/state/t/lead", &vec![0x11u8; 40 + lead]).expect("put");
        let from = engine.journal_bytes();
        engine.put("/state/t/outer", &value).expect("put");
        let to = engine.journal_bytes();
        engine.put("/state/t/behind", b"behind").expect("put");
        let image = engine.into_device();
        for index in from / P..=(to - 1) / P {
            for form in FORMS {
                let device = FaultDevice::damaged(&image, 1 + index as u64, form);
                let engine = JournalEngine::open(device).expect("mount");
                assert_eq!(
                    engine.get(FORGED_KEY),
                    Err(StatefsError::NotFound),
                    "lead {lead} block {index} {form:?}"
                );
                assert_eq!(engine.get("/state/t/outer"), Err(StatefsError::NotFound));
            }
        }
    }
}

/// Test 19: an id may lie in what the damage took.
#[test]
fn test_reject_txn_id_reuse_after_damaged_tail() {
    let fx = Fixture::build();
    assert!(fx.last_txn < fx.txn_limit);
    let mut blocks = fx.blocks_of(Class::Tail);
    blocks.extend(fx.blocks_of(Class::Head));
    blocks.extend(fx.blocks_of(Class::SnapshotEnd));
    for block in blocks {
        for form in FORMS {
            if form == Form::Zeros
                && !fx.record_crosses_into(block)
                && fx.class_of(block) == Class::Head
            {
                // A zeroed head block that opens with a record is a block
                // that was never written: nothing says an id was in it.
                continue;
            }
            let mut engine = fx.mount(block, form);
            let id = engine.txn_begin().expect("begin");
            assert!(id >= fx.txn_limit, "block {block} {form:?}: id {id} below {}", fx.txn_limit);
            let (near, far) = pair(&engine.device().inner);
            assert!(id < near.txn_limit && near == far, "both copies carry the new limit");
        }
    }
    // The undamaged store continues right behind its highest id.
    let mut engine = JournalEngine::open(copy_of(&fx.image)).expect("mount");
    assert_eq!(engine.txn_begin().expect("begin"), fx.last_txn + 1);
}

fn enc_ctx() -> statefs::enc::EncContext {
    let mut ctx = statefs::enc::EncContext::new([3u8; statefs::enc::SALT_LEN]);
    let key = statefs::enc::record_key_from_ikm(b"damage-matrix-ikm", "app").expect("key");
    let class = ctx.add_class("app", &key).expect("class");
    ctx.enroll("/state/app/", class).expect("enroll");
    ctx
}

/// The id a sealed value was written under (read without the key).
fn sealed_id(device: MemBlockDevice, key: &str) -> (u64, MemBlockDevice) {
    let engine = JournalEngine::open(device).expect("open");
    let id = statefs::enc::sealed_txn_id(&engine.get(key).expect("get")).expect("sealed");
    (id, engine.into_device())
}

/// Test 20 (finding F3): the sealed value with the highest id is deleted;
/// its id must not come back — with a compaction in between or without.
#[test]
fn test_reject_txn_id_reuse_after_deleted_highest_sealed() {
    for compact in [true, false] {
        let mut engine = fresh();
        engine.set_enc_context(enc_ctx());
        engine.put("/state/app/low", b"kept").expect("put");
        engine.put("/state/app/high", b"deleted").expect("put");
        let (high, device) = sealed_id(engine.into_device(), "/state/app/high");
        let mut engine = JournalEngine::open(device).expect("open");
        engine.set_enc_context(enc_ctx());
        engine.delete("/state/app/high").expect("delete");
        if compact {
            // No record in the new region carries the id any more.
            engine.compact_now().expect("compact");
        }
        let mut engine = JournalEngine::open(engine.into_device()).expect("reopen");
        engine.set_enc_context(enc_ctx());
        engine.put("/state/app/next", b"new").expect("put");
        let (next, _) = sealed_id(engine.into_device(), "/state/app/next");
        assert!(next > high, "compact={compact}: id {next} after {high}");
    }
}

/// Test 21: with a reservation of four, ten ids.
#[test]
fn reservation_extends_before_ids_run_out() {
    let mut engine = fresh();
    engine
        .set_compaction_config(CompactionConfig { txn_reserve: 4, ..CompactionConfig::default() });
    let mut seen = Vec::new();
    let mut limits = Vec::new();
    for _ in 0..10 {
        let id = engine.txn_begin().expect("begin");
        // Before the id is used anywhere, both copies carry a limit above it.
        let (near, far) = pair(engine.device());
        assert_eq!(near, far);
        assert!(id < near.txn_limit, "id {id} at limit {}", near.txn_limit);
        assert!(near.txn_floor <= id);
        engine.txn_append(id, "/state/t/x", b"x").expect("append");
        engine.txn_abort(id).expect("abort");
        assert!(!seen.contains(&id), "id {id} twice");
        seen.push(id);
        if limits.last() != Some(&near.txn_limit) {
            limits.push(near.txn_limit);
        }
    }
    assert_eq!(limits.len(), 3, "ten ids in reservations of four: {limits:?}");
    // A cut loses nothing: the ids continue behind the highest one seen.
    let mut engine = JournalEngine::open(engine.into_device()).expect("reopen");
    let next = engine.txn_begin().expect("begin");
    assert!(seen.iter().all(|id| next > *id));
}

/// Test 22a: a device that does not answer is not a damaged store.
#[test]
fn test_reject_transport_failure_is_not_damage() {
    let fx = Fixture::build();
    let mut device = FaultDevice::new(copy_of(&fx.image));
    device.all_reads_fail = true;
    let writes = device.writes.clone();
    assert_eq!(JournalEngine::open(device).err(), Some(StatefsError::IoError));
    assert_eq!(writes.get(), 0);

    // The superblocks answer, nothing else does: still not damage (the
    // block that answered a moment ago is asked again and is silent too).
    for silent_probe in [false, true] {
        let mut device = FaultDevice::new(copy_of(&fx.image));
        device.unreadable.extend(1..crate::BLOCKS - 1);
        device.probe_dies_after = silent_probe.then_some(4);
        let writes = device.writes.clone();
        let result = JournalEngine::open(device);
        if silent_probe {
            assert_eq!(result.err(), Some(StatefsError::IoError));
            assert_eq!(writes.get(), 0);
        } else {
            // Every region block is bad and the superblocks are fine: that
            // IS a damaged medium. The mount answers and invents nothing.
            let engine = result.expect("mount");
            assert!(engine.mount_report().damaged());
            assert!(state_of(&engine).is_empty());
            assert!(engine.lost_intervals().may_have_lost("/state/fix/k00"));
        }
    }
}

/// Test 22b: one failed read is asked again before it counts.
#[test]
fn read_error_retried_once() {
    let fx = Fixture::build();
    for block in [0, fx.at.active_first, fx.at.active_first + 9, fx.blocks_of(Class::Head)[0]] {
        let device = FaultDevice::new(copy_of(&fx.image));
        device.transient.set(Some(block));
        let engine = JournalEngine::open(device).expect("mount");
        assert!(!engine.mount_report().damaged(), "block {block}");
        assert!(engine.device().transient.get().is_none(), "block {block} was read");
        assert_eq!(state_of(&engine), fx.expected, "block {block}");
    }
}

/// Test 34: the fact `CHECKPOINT` exists for. Two puts back to back lie in
/// one block; damage to it loses both. Fails loudly if the layout changes.
#[test]
fn two_puts_back_to_back_share_a_block() {
    let mut engine = fresh();
    let from = engine.journal_bytes();
    engine.put("/state/keystore/copy-a", b"the same secret").expect("put");
    engine.put("/state/keystore/copy-b", b"the same secret").expect("put");
    let to = engine.journal_bytes();
    assert_eq!(from / P, (to - 1) / P, "both records lie in one block");
    let image = engine.into_device();
    let engine =
        JournalEngine::open(FaultDevice::damaged(&image, 1, Form::Garbage)).expect("mount");
    assert_eq!(engine.get("/state/keystore/copy-a"), Err(StatefsError::NotFound));
    assert_eq!(engine.get("/state/keystore/copy-b"), Err(StatefsError::NotFound));
}

/// Test 35: after a checkpoint every key lies in two regions — no single
/// block takes it.
#[test]
fn checkpoint_puts_every_key_in_two_regions() {
    let mut engine = fresh();
    engine.put("/state/keystore/device-key", &[0xD1u8; 64]).expect("put");
    engine.put("/state/keystore/vault-root", &[0xD2u8; 96]).expect("put");
    // What statefsd's CHECKPOINT does: compact now, answer after verify.
    let stats = engine.compact_now().expect("compact");
    assert!(engine.verify_last_compaction(&stats));
    let image = engine.into_device();
    let mut cases = 0;
    for block in 0..SMALL {
        for form in FORMS {
            cases += 1;
            let engine = JournalEngine::open(FaultDevice::damaged(&image, block, form))
                .unwrap_or_else(|err| panic!("block {block} {form:?}: {err:?}"));
            assert_eq!(
                engine.get("/state/keystore/device-key").expect("device key"),
                [0xD1u8; 64],
                "block {block} {form:?}"
            );
            assert_eq!(
                engine.get("/state/keystore/vault-root").expect("vault root"),
                [0xD2u8; 96],
                "block {block} {form:?}"
            );
            assert!(engine.lost_intervals().is_empty(), "block {block} {form:?}");
        }
    }
    assert_eq!(cases, 192);
}
