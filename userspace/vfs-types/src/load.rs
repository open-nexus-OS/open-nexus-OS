// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the wire codec of `OP_LOAD` (RFC-0123 §4) — a whole file as a memory object, its
//! arrival an event. The request names a file and moves the SEND half of the endpoint the
//! caller waits on anyway; vfsd makes an object of the file's size, fills it from offset 0
//! and answers on that endpoint, moving the object with the answer. Nobody polls a header
//! and nobody waits in a call: a UI thread asks and goes on. `tag` is the caller's own
//! number for the request, repeated in the answer. Home files only; a file over
//! [`LOAD_MAX_BYTES`] is refused by name (`E2BIG`), never cut.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (round trips, bounds, `test_reject_*`)
//! RFC: docs/rfcs/RFC-0123-pictures-own-decoders-decoded-to-the-size-shown-beside-the-ui-thread.md

use alloc::vec::Vec;

use crate::entry::MAX_PATH_LEN;

/// Frame opcode of a load (byte 0 of the request; the answer's is `OP_LOAD | 0x80`).
pub const OP_LOAD: u8 = 16;
/// The largest file a load answers with (the compute broker's bound on one input).
pub const LOAD_MAX_BYTES: u64 = 64 << 20;
/// Bytes of an answer.
pub const LOAD_REPLY_LEN: usize = 11;

const REQUEST_HEAD: usize = 5;

/// `[OP_LOAD, tag, path]`. `None`: the path is empty or longer than a path may be.
#[must_use]
pub fn encode_load_request(tag: u32, path: &str) -> Option<Vec<u8>> {
    if path.is_empty() || path.len() > MAX_PATH_LEN {
        return None;
    }
    let mut frame = Vec::with_capacity(REQUEST_HEAD + path.len());
    frame.push(OP_LOAD);
    frame.extend_from_slice(&tag.to_le_bytes());
    frame.extend_from_slice(path.as_bytes());
    Some(frame)
}

/// A request's tag and path (the whole frame, opcode included).
#[must_use]
pub fn decode_load_request(frame: &[u8]) -> Option<(u32, &str)> {
    let (head, path) = frame.split_at_checked(REQUEST_HEAD)?;
    let [OP_LOAD, a, b, c, d] = *head else { return None };
    if path.is_empty() || path.len() > MAX_PATH_LEN {
        return None;
    }
    Some((u32::from_le_bytes([a, b, c, d]), core::str::from_utf8(path).ok()?))
}

/// `[OP_LOAD | 0x80, tag, status, len]`: the RFC-0072 status and the file's length. The
/// object moves with the frame when the status is [`crate::CODE_OK`], and only then.
#[must_use]
pub fn encode_load_reply(tag: u32, status: u16, len: u32) -> [u8; LOAD_REPLY_LEN] {
    let mut frame = [0u8; LOAD_REPLY_LEN];
    frame[0] = OP_LOAD | 0x80;
    frame[1..5].copy_from_slice(&tag.to_le_bytes());
    frame[5..7].copy_from_slice(&status.to_le_bytes());
    frame[7..11].copy_from_slice(&len.to_le_bytes());
    frame
}

/// An answer's `(tag, status, len)`; `None` for any other frame.
#[must_use]
pub fn decode_load_reply(frame: &[u8]) -> Option<(u32, u16, u32)> {
    let frame: &[u8; LOAD_REPLY_LEN] = frame.try_into().ok()?;
    if frame[0] != OP_LOAD | 0x80 {
        return None;
    }
    Some((
        u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]),
        u16::from_le_bytes([frame[5], frame[6]]),
        u32::from_le_bytes([frame[7], frame[8], frame[9], frame[10]]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_and_its_answer_round_trip() {
        let frame = encode_load_request(7, "/Pictures/lake.jpg").expect("encode");
        assert_eq!(decode_load_request(&frame), Some((7, "/Pictures/lake.jpg")));
        let reply = encode_load_reply(7, crate::CODE_OK, 4_100_000);
        assert_eq!(decode_load_reply(&reply), Some((7, crate::CODE_OK, 4_100_000)));
    }

    #[test]
    fn test_reject_load_requests_of_another_shape() {
        assert!(encode_load_request(1, "").is_none());
        assert!(encode_load_request(1, &"x".repeat(MAX_PATH_LEN + 1)).is_none());
        // No path, another opcode, a path that is not text, a path over the bound.
        assert_eq!(decode_load_request(&[OP_LOAD, 1, 0, 0, 0]), None);
        assert_eq!(decode_load_request(&[crate::OP_READ_VMO, 1, 0, 0, 0, b'/']), None);
        assert_eq!(decode_load_request(&[OP_LOAD, 1, 0, 0, 0, 0xFF, 0xFE]), None);
        let mut long = alloc::vec![OP_LOAD, 1, 0, 0, 0];
        long.resize(REQUEST_HEAD + MAX_PATH_LEN + 1, b'x');
        assert_eq!(decode_load_request(&long), None);
        assert_eq!(decode_load_request(&[]), None);
    }

    #[test]
    fn test_reject_load_answers_of_another_shape() {
        let reply = encode_load_reply(1, 0, 16);
        assert_eq!(decode_load_reply(&reply[..LOAD_REPLY_LEN - 1]), None);
        let mut other = reply;
        other[0] = OP_LOAD;
        assert_eq!(decode_load_reply(&other), None);
        let mut longer = reply.to_vec();
        longer.push(0);
        assert_eq!(decode_load_reply(&longer), None);
    }
}
