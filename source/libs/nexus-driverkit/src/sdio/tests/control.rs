// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The transport's control frames: the bytes RFC-0135 names, and what is none of them.

use crate::sdio::control::*;

fn bytes(frame: Frame) -> alloc::vec::Vec<u8> {
    let (raw, len) = frame.encode();
    raw[..len].to_vec()
}

#[test]
fn the_frames_are_the_bytes_the_rfc_names() {
    assert_eq!(bytes(Frame::Open { func: 1, block_log2: 9 }), [b'S', b'B', 1, 1, 1, 9]);
    assert_eq!(bytes(Frame::Wake), [b'S', b'B', 1, 2]);
    assert_eq!(bytes(Frame::Stats), [b'S', b'B', 1, 4]);
    assert_eq!(bytes(Frame::SelftestCrash), [b'S', b'B', 1, 5]);
    let gone = bytes(Frame::BusGone { epoch: 0x0403_0201 });
    assert_eq!(gone, [b'S', b'B', 1, 0x10, 1, 2, 3, 4]);
    assert_eq!(answer(OP_OPEN, Status::Absent), [b'S', b'B', 1, 0x81, 2, 0, 0, 0]);
}

#[test]
fn every_frame_round_trips() {
    for frame in [
        Frame::Open { func: 7, block_log2: 11 },
        Frame::Wake,
        Frame::Stats,
        Frame::SelftestCrash,
        Frame::BusGone { epoch: u32::MAX },
    ] {
        assert_eq!(Frame::parse(&bytes(frame)), Ok(frame));
    }
    for status in [Status::Ok, Status::Refused, Status::Absent, Status::Failed] {
        assert_eq!(parse_answer(&answer(OP_WAKE, status), OP_WAKE), Ok(Some(status)));
    }
}

#[test]
fn test_reject_frames_of_another_wire_length_or_version() {
    assert_eq!(Frame::parse(b""), Err(WireError::Length));
    assert_eq!(Frame::parse(b"SB\x01"), Err(WireError::Length));
    assert_eq!(Frame::parse(b"ND\x01\x02"), Err(WireError::Magic));
    assert_eq!(Frame::parse(b"SB\x02\x02"), Err(WireError::Version));
    assert_eq!(Frame::parse(b"SB\x01\x03"), Err(WireError::Op));
    // The answer to a request is no request.
    assert_eq!(Frame::parse(&answer(OP_OPEN, Status::Ok)), Err(WireError::Op));
    for (frame, len) in [
        (Frame::Open { func: 1, block_log2: 9 }, 6),
        (Frame::Wake, 4),
        (Frame::BusGone { epoch: 1 }, 8),
    ] {
        let mut raw = bytes(frame);
        raw.push(0);
        assert_eq!(Frame::parse(&raw), Err(WireError::Length));
        assert_eq!(raw.len(), len + 1);
        assert_eq!(Frame::parse(&raw[..len - 1]), Err(WireError::Length));
    }
}

#[test]
fn test_reject_an_answer_to_another_op_or_of_an_unknown_status() {
    let ok = answer(OP_OPEN, Status::Ok);
    assert_eq!(parse_answer(&ok, OP_WAKE), Err(WireError::Op));
    assert_eq!(parse_answer(&ok[..7], OP_OPEN), Err(WireError::Length));
    let mut odd = ok;
    odd[4] = 9;
    assert_eq!(parse_answer(&odd, OP_OPEN), Ok(None));
    odd = ok;
    odd[6] = 1;
    assert_eq!(parse_answer(&odd, OP_OPEN), Err(WireError::Reserved));
}
