// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Unit tests of the journal v2 record set and its bounded
//! transaction table (split out of journal_v2.rs for the size ratchet).
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file IS the coverage

use super::*;

#[test]
fn v2_record_shapes_roundtrip() {
    for bytes in [
        encode_prepare(7),
        encode_payload(7, "/state/test/a", b"chunk").expect("payload"),
        encode_commit(7),
        encode_abort(7),
        encode_sync_barrier(),
        encode_checkpoint(3, 42),
    ] {
        let (record, consumed) = parse_record(&bytes).expect("parse").expect("record");
        assert_eq!(consumed, bytes.len());
        assert_eq!(checked_record_len(&bytes), Some(bytes.len()));
        // Ids survive the trip.
        let id_bearing = matches!(
            record.op,
            JournalOpCode::TxnPrepare | JournalOpCode::TxnCommit | JournalOpCode::TxnAbort
        );
        assert!(!id_bearing || read_u64(&record.value) == 7);
    }
}

#[test]
fn test_reject_bad_shape_is_corrupted() {
    // PREPARE with a 4-byte value: valid CRC, invalid shape.
    let bytes = encode_record(JournalOpCode::TxnPrepare, "", &[1, 2, 3, 4]);
    assert!(matches!(parse_record(&bytes), Err(StatefsError::Corrupted)));
    assert_eq!(checked_record_len(&bytes), None);
}

#[test]
fn test_reject_record_len_over_caps() {
    let mut bytes = encode_record(JournalOpCode::Put, "/state/t/k", b"v");
    // Unknown opcode.
    bytes[4] = 0xFF;
    assert_eq!(checked_record_len(&bytes), None);
    bytes[4] = JournalOpCode::Put as u8;
    // Value length above the cap.
    bytes[7..11].copy_from_slice(&((MAX_VALUE_SIZE as u32) + 1).to_le_bytes());
    assert_eq!(checked_record_len(&bytes), None);
    // Key length above the cap.
    bytes[7..11].copy_from_slice(&1u32.to_le_bytes());
    bytes[5..7].copy_from_slice(&256u16.to_le_bytes());
    assert_eq!(checked_record_len(&bytes), None);
    // Not a record at all, and a header cut short.
    assert_eq!(checked_record_len(&[0u8; 15]), None);
    assert_eq!(checked_record_len(&crate::JOURNAL_MAGIC.to_le_bytes()), None);
}

#[test]
fn txn_table_caps_are_hard() {
    let mut table = TxnTable::new();
    for id in 0..MAX_OPEN_TXNS as u64 {
        table.begin(id).expect("begin");
    }
    assert_eq!(table.begin(99), Err(StatefsError::IoError));
    // Per-txn key cap.
    for i in 0..MAX_TXN_KEYS {
        let key = alloc::format!("/state/t/{i}");
        table.append(0, &key, b"x").expect("append");
    }
    assert_eq!(table.append(0, "/state/t/overflow", b"x"), Err(StatefsError::ValueTooLarge));
    // Same-key chunks concatenate without a new key slot.
    table.append(0, "/state/t/0", b"y").expect("append same key");
}

#[test]
fn gap_poisons_every_open_transaction() {
    let mut kv = alloc::collections::BTreeMap::new();
    let mut replayer = Replayer::new();
    let rec = |bytes: Vec<u8>| parse_record(&bytes).expect("parse").expect("record").0;
    replayer.apply(&mut kv, rec(encode_prepare(5)));
    replayer.apply(&mut kv, rec(encode_payload(5, "/state/t/a", b"one").expect("payload")));
    replayer.on_gap();
    // Intact records behind the gap must not complete the transaction.
    replayer.apply(&mut kv, rec(encode_payload(5, "/state/t/b", b"two").expect("payload")));
    replayer.apply(&mut kv, rec(encode_commit(5)));
    assert!(kv.is_empty(), "a transaction open at a gap never applies");
    // A transaction that starts behind the gap is unaffected.
    replayer.apply(&mut kv, rec(encode_prepare(6)));
    replayer.apply(&mut kv, rec(encode_payload(6, "/state/t/c", b"three").expect("payload")));
    replayer.apply(&mut kv, rec(encode_commit(6)));
    assert_eq!(kv.get("/state/t/c").map(Vec::as_slice), Some(&b"three"[..]));
    let outcome = replayer.finish();
    assert_eq!(outcome.next_txn, 7);
    assert!(outcome.orphans > 0);
}
