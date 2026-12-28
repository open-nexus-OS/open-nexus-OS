// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Host contract of statefsd's read gate (RFC-0139): the whole
//! table of what a `GET`, a `LIST` and a `CHECKPOINT` may answer per
//! backing, the lost key ranges across a reopen and a heal, the refusal
//! lines once per boot, the wire of ops 13 and 14, and a list read whole
//! through the engine and the pager the client uses. Synthetic keys and
//! values only.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use statefs::protocol::{self as proto, LocalRequest, Request};
use statefs::{JournalEngine, LostIntervals, StatefsError};
use statefsd::after_mount::after_mount;
use statefsd::read_gate::{
    checkpoint_now, decide_checkpoint, decide_get, decide_list, enrolled, Backing, GetAnswer,
    RefusalLatch,
};
use storage::{BlockDevice, MemBlockDevice};

const ENROLLED_KEY: &str = "/state/keystore/device.signing";
const BOOT_KEY: &str = "/state/boot/slot";
const ORDINARY_KEY: &str = "/state/settings/theme";

fn none_lost() -> LostIntervals {
    LostIntervals::default()
}

#[test]
fn backing_is_read_from_the_device_first() {
    // A disk engine is the store whatever the window says.
    assert_eq!(Backing::of(true, true), Backing::Disk);
    assert_eq!(Backing::of(true, false), Backing::Disk);
    assert_eq!(Backing::of(false, true), Backing::Waiting);
    assert_eq!(Backing::of(false, false), Backing::Ram);
    assert!(enrolled(ENROLLED_KEY) && enrolled(BOOT_KEY) && enrolled("/state/selftest/secure/x"));
    assert!(
        !enrolled(ORDINARY_KEY) && !enrolled("/state/keystorex") && !enrolled("/state/app/1/k")
    );
}

#[test]
fn test_reject_read_while_waiting_is_unavailable_not_absent() {
    let lost = none_lost();
    for key in [ENROLLED_KEY, BOOT_KEY, ORDINARY_KEY] {
        for hit in [false, true] {
            let answer = decide_get(Backing::Waiting, key, hit, &lost);
            assert_eq!(answer, GetAnswer::Unavailable, "{key} hit={hit}");
            assert_eq!(answer.refusal(), Some(proto::STATUS_UNAVAILABLE));
        }
    }
    assert_eq!(decide_list(Backing::Waiting), Some(proto::STATUS_UNAVAILABLE));
    // The client reads 13 as its own error, never as "not found".
    assert_eq!(proto::error_from_status(proto::STATUS_UNAVAILABLE), StatefsError::Unavailable);
    assert_ne!(proto::STATUS_UNAVAILABLE, proto::STATUS_NOT_FOUND);
}

#[test]
fn test_reject_enrolled_miss_on_ram_is_unavailable() {
    let lost = none_lost();
    for key in [ENROLLED_KEY, BOOT_KEY, "/state/selftest/secure/k"] {
        assert_eq!(decide_get(Backing::Ram, key, false, &lost), GetAnswer::Unavailable, "{key}");
    }
}

#[test]
fn ordinary_miss_on_ram_is_not_found() {
    let answer = decide_get(Backing::Ram, ORDINARY_KEY, false, &none_lost());
    assert_eq!(answer, GetAnswer::NotFound);
    assert_eq!(answer.refusal(), Some(proto::STATUS_NOT_FOUND));
    assert_eq!(decide_list(Backing::Ram), None);
}

#[test]
fn hit_on_ram_is_served() {
    for key in [ENROLLED_KEY, ORDINARY_KEY] {
        let answer = decide_get(Backing::Ram, key, true, &none_lost());
        assert_eq!((answer, answer.refusal()), (GetAnswer::Serve, None), "{key}");
    }
}

#[test]
fn disk_answers_are_the_stores() {
    let lost = none_lost();
    assert_eq!(decide_get(Backing::Disk, ENROLLED_KEY, true, &lost), GetAnswer::Serve);
    assert_eq!(decide_get(Backing::Disk, ENROLLED_KEY, false, &lost), GetAnswer::NotFound);
    assert_eq!(decide_get(Backing::Disk, ORDINARY_KEY, false, &lost), GetAnswer::NotFound);
    assert_eq!(decide_list(Backing::Disk), None);
}

/// A store whose snapshot lost a block that the previous generation
/// cannot give back (both regions damaged): the mount names the range.
fn store_with_unrepaired_gap() -> (MemBlockDevice, Vec<String>) {
    let mut engine = JournalEngine::open(MemBlockDevice::new(512, 128)).expect("open");
    let mut keys = Vec::new();
    for i in 0..24 {
        let key = format!("/state/keystore/k{i:02}");
        engine.put(&key, &[i as u8; 200]).expect("put");
        keys.push(key);
    }
    engine.put(ORDINARY_KEY, b"dark").expect("put");
    engine.compact_now().expect("compact");
    let mut device = engine.into_device();
    let at = statefs::locate(&device).expect("locate");
    // A block inside the snapshot, and the block that opens the previous
    // generation.
    device.raw_block_mut(at.active_first + 3).expect("block").fill(0xA5);
    device.raw_block_mut(at.inactive_first).expect("block").fill(0xA5);
    (device, keys)
}

#[test]
fn test_reject_miss_inside_unrepaired_interval_is_damaged() {
    let (device, keys) = store_with_unrepaired_gap();
    let mut engine = JournalEngine::open(device).expect("mount");
    let mut lost = none_lost();
    let (mut lines, mut audits) = (Vec::new(), Vec::new());
    after_mount(&mut engine, &mut lost, &mut |l| lines.push(l.to_string()), &mut |a| {
        audits.push(a.to_string())
    });
    assert!(!lost.is_empty());
    let missing: Vec<_> = keys.iter().filter(|key| engine.get(key).is_err()).collect();
    assert!(!missing.is_empty() && missing.len() < keys.len(), "some keys lost, not all");
    for key in &keys {
        let hit = engine.get(key).is_ok();
        let answer = decide_get(Backing::Disk, key, hit, &lost);
        if hit {
            assert_eq!(answer, GetAnswer::Serve, "{key}: a value that is there is served");
        } else {
            assert_eq!(answer, GetAnswer::Damaged, "{key}");
            assert_eq!(answer.refusal(), Some(proto::STATUS_DAMAGED));
        }
    }
    assert_eq!(proto::error_from_status(proto::STATUS_DAMAGED), StatefsError::Damaged);
}

#[test]
fn miss_outside_lost_interval_is_not_found() {
    let (device, _) = store_with_unrepaired_gap();
    let mut engine = JournalEngine::open(device).expect("mount");
    let mut lost = none_lost();
    after_mount(&mut engine, &mut lost, &mut |_| {}, &mut |_| {});
    // Enrolled, never written, and sorted outside the lost range.
    for key in ["/state/boot/never", "/state/keystore/zz-never", "/state/keystore/a-never"] {
        assert_eq!(decide_get(Backing::Disk, key, false, &lost), GetAnswer::NotFound, "{key}");
    }
    // An ordinary key inside the range keeps its ordinary answer.
    assert_eq!(decide_get(Backing::Disk, "/state/keystore-x", false, &lost), GetAnswer::NotFound);
}

#[test]
fn lost_intervals_survive_reopen_within_the_boot() {
    let (device, keys) = store_with_unrepaired_gap();
    let mut engine = JournalEngine::open(device).expect("mount");
    let mut lost = none_lost();
    after_mount(&mut engine, &mut lost, &mut |_| {}, &mut |_| {});
    let before = lost.clone();
    let lost_key = keys.iter().find(|key| engine.get(key).is_err()).expect("a lost key").clone();

    // The heal rotated: the store is consistent again and knows of no gap.
    assert!(!engine.needs_rotation());
    engine.reopen().expect("reopen");
    assert!(engine.lost_intervals().is_empty(), "the medium no longer says it");
    assert!(!engine.mount_report().damaged());
    let mut lines = Vec::new();
    after_mount(&mut engine, &mut lost, &mut |l| lines.push(l.to_string()), &mut |_| {});
    assert!(lines.is_empty(), "a clean mount says nothing: {lines:?}");
    // statefsd still does.
    assert_eq!(lost, before);
    assert_eq!(decide_get(Backing::Disk, &lost_key, false, &lost), GetAnswer::Damaged);
}

#[test]
fn more_than_sixteen_gaps_marks_every_enrolled_miss() {
    let mut lost = none_lost();
    for i in 0..statefs::repair::MAX_GAPS + 1 {
        let mut one = LostIntervals::default();
        one.intervals.push(statefs::LostInterval {
            lo: Some(format!("/state/keystore/g{i:02}a")),
            hi: Some(format!("/state/keystore/g{i:02}z")),
        });
        lost.merge(&one);
    }
    assert!(lost.overflow);
    // Above the bound nothing enrolled is called absent.
    for key in ["/state/boot/never", "/state/keystore/zz-never", ENROLLED_KEY] {
        assert_eq!(decide_get(Backing::Disk, key, false, &lost), GetAnswer::Damaged, "{key}");
    }
    assert_eq!(decide_get(Backing::Disk, ORDINARY_KEY, false, &lost), GetAnswer::NotFound);
    assert_eq!(decide_get(Backing::Disk, ENROLLED_KEY, true, &lost), GetAnswer::Serve);
}

#[test]
fn refusal_lines_are_said_once_per_boot() {
    let mut latch = RefusalLatch::default();
    assert_eq!(latch.line_for(proto::STATUS_NOT_FOUND), None);
    assert_eq!(
        latch.line_for(proto::STATUS_UNAVAILABLE),
        Some("statefsd: absence refused (not mounted)")
    );
    assert_eq!(latch.line_for(proto::STATUS_UNAVAILABLE), None);
    assert_eq!(latch.line_for(proto::STATUS_DAMAGED), Some("statefsd: absence refused (damaged)"));
    assert_eq!(latch.line_for(proto::STATUS_DAMAGED), None);
}

#[test]
fn test_reject_checkpoint_without_cap() {
    // The capability is asked first: nothing else is learned without it.
    for backing in [Backing::Waiting, Backing::Ram, Backing::Disk] {
        for open in [0, 1] {
            assert_eq!(decide_checkpoint(false, backing, open), Some(proto::STATUS_ACCESS_DENIED));
        }
    }
}

#[test]
fn test_reject_checkpoint_off_disk_is_unavailable() {
    assert_eq!(decide_checkpoint(true, Backing::Waiting, 0), Some(proto::STATUS_UNAVAILABLE));
    assert_eq!(decide_checkpoint(true, Backing::Ram, 0), Some(proto::STATUS_UNAVAILABLE));
    assert_eq!(decide_checkpoint(true, Backing::Disk, 0), None);
}

#[test]
fn checkpoint_busy_while_txn_open() {
    let mut engine = JournalEngine::open(MemBlockDevice::new(512, 64)).expect("open");
    engine.put("/state/keystore/a", b"one").expect("put");
    let txn = engine.txn_begin().expect("begin");
    assert_eq!(
        decide_checkpoint(true, Backing::Disk, engine.open_txns()),
        Some(proto::STATUS_BUSY)
    );
    engine.txn_abort(txn).expect("abort");
    assert_eq!(decide_checkpoint(true, Backing::Disk, engine.open_txns()), None);
    // It compacts and answers after the readback: the key is in both regions.
    let generation = engine.generation();
    let stats = checkpoint_now(&mut engine).expect("checkpoint");
    assert_eq!(stats.generation, generation + 1);
    let mut device = engine.into_device();
    let at = statefs::locate(&device).expect("locate");
    device.raw_block_mut(at.active_first).expect("block").fill(0xA5);
    let engine = JournalEngine::open(device).expect("mount");
    assert_eq!(engine.get("/state/keystore/a").expect("get"), b"one");
}

/// A device whose writes fail from a given moment on.
struct FailingWrites {
    inner: MemBlockDevice,
    fail: bool,
}

impl BlockDevice for FailingWrites {
    fn block_size(&self) -> usize {
        self.inner.block_size()
    }
    fn block_count(&self) -> u64 {
        self.inner.block_count()
    }
    fn read_block(&self, block_idx: u64, buf: &mut [u8]) -> Result<(), storage::BlockError> {
        self.inner.read_block(block_idx, buf)
    }
    fn write_block(&mut self, block_idx: u64, buf: &[u8]) -> Result<(), storage::BlockError> {
        if self.fail {
            return Err(storage::BlockError::IoError);
        }
        self.inner.write_block(block_idx, buf)
    }
    fn sync(&mut self) -> Result<(), storage::BlockError> {
        self.inner.sync()
    }
}

#[test]
fn test_reject_checkpoint_that_cannot_write_is_an_io_error() {
    let device = FailingWrites { inner: MemBlockDevice::new(512, 64), fail: false };
    let mut engine = JournalEngine::open(device).expect("open");
    engine.put("/state/keystore/a", b"one").expect("put");
    let mut device = engine.into_device();
    device.fail = true;
    let mut engine = JournalEngine::open(device).expect("open");
    assert_eq!(checkpoint_now(&mut engine).err(), Some(proto::STATUS_IO_ERROR));
    // The store answers as before.
    assert_eq!(engine.get("/state/keystore/a").expect("get"), b"one");
}

#[test]
fn ops_13_and_14_decode_and_reject_malformed() {
    assert_eq!((proto::OP_LIST_FROM, proto::OP_CHECKPOINT), (13, 14));
    assert_eq!((proto::STATUS_UNAVAILABLE, proto::STATUS_DAMAGED), (13, 14));
    fn local(frame: &[u8]) -> Result<LocalRequest<'_>, u8> {
        proto::decode_local_request_with_nonce(frame).map(|(request, _)| request)
    }
    let checkpoint = proto::encode_checkpoint_request();
    assert!(proto::is_local_op(checkpoint[3]) && proto::is_local_op(proto::OP_LIST_FROM));
    assert!(!proto::is_local_op(proto::OP_LIST) && !proto::is_local_op(proto::OP_GET));
    assert_eq!(local(&checkpoint), Ok(LocalRequest::Checkpoint));
    let mut with_payload = checkpoint.clone();
    with_payload.push(0);
    assert_eq!(local(&with_payload), Err(proto::STATUS_MALFORMED));
    // The decoder of the six ordinary ops (the remote gateway's) refuses
    // both; the local decoder refuses everything else.
    assert_eq!(proto::decode_request(&checkpoint), Err(proto::STATUS_UNSUPPORTED));
    let list_from = proto::encode_list_from_request("/state/", "", 8).expect("enc");
    assert_eq!(proto::decode_request(&list_from), Err(proto::STATUS_UNSUPPORTED));
    assert_eq!(local(&proto::encode_sync_request()), Err(proto::STATUS_UNSUPPORTED));
    assert_eq!(local(&[b'S', b'F', 9, 14]), Err(proto::STATUS_MALFORMED));
    assert_eq!(local(&[b'S', b'F', 2, 14, 0, 0]), Err(proto::STATUS_MALFORMED));
    // The answer is a status frame of op 14.
    let rsp =
        proto::encode_status_response_with_nonce(proto::OP_CHECKPOINT, proto::STATUS_OK, None);
    assert_eq!(proto::decode_status_response(proto::OP_CHECKPOINT, &rsp), Ok(proto::STATUS_OK));
    let rsp = proto::encode_status_response_with_nonce(
        proto::OP_CHECKPOINT,
        proto::STATUS_UNAVAILABLE,
        Some(5),
    );
    assert_eq!(
        proto::decode_status_response(proto::OP_CHECKPOINT, &rsp),
        Ok(proto::STATUS_UNAVAILABLE)
    );
}

/// What `read_os::handle_list` does with a decoded request, on the host.
fn serve_list(engine: &JournalEngine<MemBlockDevice>, frame: &[u8]) -> Vec<u8> {
    let (op, prefix, after, limit) = if proto::is_local_op(frame[3]) {
        match proto::decode_local_request_with_nonce(frame) {
            Ok((LocalRequest::ListFrom { prefix, after, limit }, _)) => {
                (proto::OP_LIST_FROM, prefix, after, limit)
            }
            other => panic!("not a list request: {other:?}"),
        }
    } else {
        match proto::decode_request(frame) {
            Ok(Request::List { prefix, limit }) => (proto::OP_LIST, prefix, "", limit),
            other => panic!("not a list request: {other:?}"),
        }
    };
    let (keys, more) = engine.list_after(prefix, after, usize::from(limit)).expect("list");
    proto::encode_list_page(op, proto::STATUS_OK, &keys, more, proto::MAX_LIST_RESPONSE_BYTES, None)
}

#[test]
fn list_pages_are_complete_and_ordered() {
    let mut engine = JournalEngine::open(MemBlockDevice::new(512, 1024)).expect("open");
    let mut expected = Vec::new();
    for i in 0..600 {
        // Long keys: one answer holds far fewer than the limit asks for.
        let key = format!("/state/list/{}-{i:03}", "k".repeat(180));
        engine.put(&key, b"v").expect("put");
        expected.push(key);
    }
    engine.put("/state/other/x", b"v").expect("put");
    let mut exchanges = 0;
    let keys = proto::list::collect_pages(u16::MAX, |after, limit| {
        exchanges += 1;
        let frame = proto::encode_list_from_request("/state/list/", after, limit).expect("enc");
        let rsp = serve_list(&engine, &frame);
        assert!(rsp.len() <= proto::MAX_LIST_RESPONSE_BYTES);
        proto::decode_list_page(proto::OP_LIST_FROM, &rsp)
    })
    .expect("pages");
    assert_eq!(keys, expected);
    assert!(exchanges > 20, "the byte bound cut every answer: {exchanges} exchanges");

    // The old op still answers, and its cut is not silent any more.
    let frame = proto::encode_list_request("/state/list/", 256).expect("enc");
    let rsp = serve_list(&engine, &frame);
    let (page, more) = proto::decode_list_page(proto::OP_LIST, &rsp).expect("decode");
    assert!(more && page.len() < 256);
    assert_eq!(proto::decode_list_response(&rsp).expect("old decoder"), page);
}
