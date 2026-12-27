// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The control frames between a net driver and the stack (RFC-0105 §1): the bytes are
//! the contract every net driver and netstackd implement.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_SCOPE: `nexus_driverkit::netring::control`
//! TEST_SCENARIOS: the golden bytes of every op and of the NOTIFY answer; rejects: length,
//!   magic, version, an answer where a request belongs, the answer to another op, reserved bytes

#![allow(clippy::unwrap_used, clippy::expect_used)]

use nexus_driverkit::netring::control::{
    answer, from_harness, parse_answer, parse_request, request, WireError, OP_ATTACH, OP_DESK,
    OP_NOTIFY, OP_RING, OP_SELFTEST_CRASH, OP_STATS, STATUS_OK, STATUS_REFUSED,
};

/// Only the harness ends a driver: not the stack, not another driver, not a sender the kernel
/// attributes to nobody.
#[test]
fn test_reject_crash_from_a_foreign_sender() {
    let id = nexus_abi::service_id_from_name;
    assert!(from_harness(id(b"selftest-client")));
    for foreign in [0, u64::MAX, id(b"netstackd"), id(b"emacd"), id(b"selftest-client2")] {
        assert!(!from_harness(foreign));
    }
}

#[test]
fn the_frames_are_the_bytes_the_rfc_names() {
    assert_eq!(request(OP_ATTACH), [b'N', b'D', 1, 1]);
    assert_eq!(request(OP_NOTIFY), [b'N', b'D', 1, 2]);
    assert_eq!(request(OP_RING), [b'N', b'D', 1, 3]);
    assert_eq!(request(OP_STATS), [b'N', b'D', 1, 4]);
    assert_eq!(request(OP_SELFTEST_CRASH), [b'N', b'D', 1, 5]);
    assert_eq!(request(OP_DESK), [b'N', b'D', 1, 6]);
    assert_eq!(answer(OP_NOTIFY, STATUS_OK), [b'N', b'D', 1, 0x82, 0, 0, 0, 0]);
    assert_eq!(answer(OP_NOTIFY, STATUS_REFUSED), [b'N', b'D', 1, 0x82, 1, 0, 0, 0]);
    assert_eq!(answer(OP_STATS, 3), [b'N', b'D', 1, 0x84, 3, 0, 0, 0]);
}

#[test]
fn every_op_round_trips() {
    for op in [OP_ATTACH, OP_NOTIFY, OP_RING, OP_STATS, OP_SELFTEST_CRASH, OP_DESK] {
        assert_eq!(parse_request(&request(op)), Ok(op));
        for status in [0, 1, 0xFF] {
            assert_eq!(parse_answer(&answer(op, status), op), Ok(status));
        }
    }
}

#[test]
fn test_reject_a_request_of_another_length() {
    assert_eq!(parse_request(&[]), Err(WireError::Length));
    assert_eq!(parse_request(b"ND\x01"), Err(WireError::Length));
    assert_eq!(parse_request(b"ND\x01\x04\x00"), Err(WireError::Length));
    assert_eq!(parse_request(&[0u8; 512]), Err(WireError::Length));
}

#[test]
fn test_reject_a_request_with_a_foreign_magic_or_version() {
    assert_eq!(parse_request(b"NS\x01\x04"), Err(WireError::Magic));
    assert_eq!(parse_request(b"nd\x01\x04"), Err(WireError::Magic));
    assert_eq!(parse_request(b"ND\x02\x04"), Err(WireError::Version));
    assert_eq!(parse_request(b"ND\x00\x04"), Err(WireError::Version));
}

#[test]
fn test_reject_an_answer_where_a_request_belongs() {
    assert_eq!(parse_request(b"ND\x01\x84"), Err(WireError::Op));
}

#[test]
fn test_reject_an_answer_that_is_not_this_exchanges() {
    // Another op's answer, a request, a short and a long frame, reserved bytes set.
    assert_eq!(parse_answer(&answer(OP_STATS, 0), OP_NOTIFY), Err(WireError::Op));
    assert_eq!(parse_answer(b"ND\x01\x02\x00\x00\x00\x00", OP_NOTIFY), Err(WireError::Op));
    assert_eq!(parse_answer(&request(OP_NOTIFY), OP_NOTIFY), Err(WireError::Length));
    assert_eq!(parse_answer(&[0u8; 9], OP_NOTIFY), Err(WireError::Length));
    assert_eq!(parse_answer(b"ND\x01\x82\x00\x00\x00\x01", OP_NOTIFY), Err(WireError::Reserved));
    assert_eq!(parse_answer(b"ND\x01\x82\x00\x01\x00\x00", OP_NOTIFY), Err(WireError::Reserved));
    assert_eq!(parse_answer(b"NE\x01\x82\x00\x00\x00\x00", OP_NOTIFY), Err(WireError::Magic));
    assert_eq!(parse_answer(b"ND\x03\x82\x00\x00\x00\x00", OP_NOTIFY), Err(WireError::Version));
}
