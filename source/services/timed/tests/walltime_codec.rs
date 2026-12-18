// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `OP_GET_WALLTIME`'s frames (RFC-0076) as a caller builds and reads them.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file
//!
//! A caller that reads the clock — the TLS clock adapter (RFC-0129) — never takes a time out of
//! a frame of another shape, another op or another family.

use timed::protocol::{
    MAGIC0, MAGIC1, OP_CLOCK_STATE, OP_GET_WALLTIME, OP_RESPONSE, STATUS_OK, STATUS_UNAVAILABLE,
    VERSION, WALLTIME_REQ_LEN, WALLTIME_RSP_LEN,
};
use timed::{decode_walltime_rsp, encode_walltime_req, encode_walltime_rsp, WalltimeRsp};

#[test]
fn the_request_is_the_header_and_the_nonce() {
    let req = encode_walltime_req(0x0102_0304);
    assert_eq!(req.len(), WALLTIME_REQ_LEN);
    assert_eq!(req, [MAGIC0, MAGIC1, VERSION, OP_GET_WALLTIME, 4, 3, 2, 1]);
}

#[test]
fn a_reply_round_trips_with_its_status_nonce_and_time() {
    for rsp in [
        WalltimeRsp { status: STATUS_OK, nonce: 7, epoch_ns: 1_800_000_000_000_000_000 },
        WalltimeRsp { status: STATUS_UNAVAILABLE, nonce: u32::MAX, epoch_ns: 0 },
    ] {
        assert_eq!(decode_walltime_rsp(&encode_walltime_rsp(&rsp)), Some(rsp));
    }
}

#[test]
fn test_reject_walltime_rsp_wrong_length() {
    let ok = encode_walltime_rsp(&WalltimeRsp { status: STATUS_OK, nonce: 1, epoch_ns: 2 });
    assert_eq!(decode_walltime_rsp(&ok[..WALLTIME_RSP_LEN - 1]), None);
    let mut long = ok.to_vec();
    long.push(0);
    assert_eq!(decode_walltime_rsp(&long), None);
    assert_eq!(decode_walltime_rsp(&[]), None);
}

#[test]
fn test_reject_walltime_rsp_of_another_op_or_family() {
    let ok = encode_walltime_rsp(&WalltimeRsp { status: STATUS_OK, nonce: 1, epoch_ns: 2 });
    let mut other_op = ok;
    other_op[3] = OP_CLOCK_STATE | OP_RESPONSE;
    assert_eq!(decode_walltime_rsp(&other_op), None);
    let mut request_op = ok;
    request_op[3] = OP_GET_WALLTIME;
    assert_eq!(decode_walltime_rsp(&request_op), None);
    let mut other_family = ok;
    other_family[0] ^= 0xff;
    assert_eq!(decode_walltime_rsp(&other_family), None);
}
