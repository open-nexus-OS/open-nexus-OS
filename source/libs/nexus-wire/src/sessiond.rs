// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Session-authority wire protocol (TASK-0065B). `sessiond` is the single
//! authority for session state (greeter → active; locked designed-in but
//! reserved) and the user registry; clients (windowd greeter, abilitymgr
//! launch gate) query it request/reply or watch it.
//!
//! Version 2 (RFC-0138): `LOGIN` carries the vault's grant. sessiond never sees a password; it
//! asks the vault whether the grant is this user's, made for the sender of the request.

use crate::codec::{self, Reader, Writer};
use crate::vault::user::{Grant, GRANT_LEN, MAX_USER_LEN};

/// First magic byte (`'S'`).
pub const MAGIC0: u8 = b'S';
/// Second magic byte (`'N'`).
pub const MAGIC1: u8 = b'N';
/// Protocol version.
pub const VERSION: u8 = 2;

/// Query session state + the user registry.
pub const OP_GET_STATE: u8 = 1;
/// Log a user in (greeter → active), with the vault's grant when the user has a password.
pub const OP_LOGIN: u8 = 2;
/// Lock the active session. Reserved: answers `STATUS_UNSUPPORTED` today.
pub const OP_LOCK: u8 = 3;
/// Subscribe to session-state PUSHES (TASK-0324 P7-c): the request moves a SEND cap of the
/// subscriber's push channel; sessiond answers `[S, N, ver, OP_WATCH|0x80, status]` on that
/// same cap and then pushes one GET_STATE-shaped frame at once and one per state change.
/// The subscriber never asks again — no probe cadence, no login poll.
pub const OP_WATCH: u8 = 4;

/// Operation succeeded.
pub const STATUS_OK: u8 = 0;
/// Request frame was malformed.
pub const STATUS_MALFORMED: u8 = 1;
/// Operation is not supported (yet).
pub const STATUS_UNSUPPORTED: u8 = 2;
/// LOGIN named a user id that is not in the registry.
pub const STATUS_UNKNOWN_USER: u8 = 3;
/// Operation is invalid in the current session state.
pub const STATUS_WRONG_STATE: u8 = 4;
/// The user has a password and the vault does not take this grant.
pub const STATUS_DENIED: u8 = 5;
/// The vault did not answer: nobody logs in without its word.
pub const STATUS_UNAVAILABLE: u8 = 6;
/// The user's credential is there and no copy of it opens.
pub const STATUS_DAMAGED: u8 = 7;

/// Length of the largest `LOGIN` request.
pub const LOGIN_REQ_MAX_LEN: usize = 4 + 1 + MAX_USER_LEN + GRANT_LEN;

/// Wire value for the greeter state (no session yet).
pub const STATE_GREETER: u8 = 0;
/// Wire value for an active session.
pub const STATE_ACTIVE: u8 = 1;
/// Wire value for a locked session (reserved).
pub const STATE_LOCKED: u8 = 2;
/// `active_idx` value when no user is active.
pub const NO_ACTIVE_USER: u8 = 0xFF;

/// Byte offset where GET_STATE response user entries begin
/// (after status + state + active_idx + count).
pub const GET_STATE_BODY_OFFSET: usize = 8;

/// Encodes a GET_STATE request: `[S, N, ver, OP_GET_STATE]`.
pub fn encode_get_state(out: &mut [u8; 4]) {
    *out = [MAGIC0, MAGIC1, VERSION, OP_GET_STATE];
}

/// Encodes a WATCH request: `[S, N, ver, OP_WATCH]` (the push channel's SEND cap travels as
/// the frame's moved capability).
pub fn encode_watch_req(out: &mut [u8; 4]) {
    *out = [MAGIC0, MAGIC1, VERSION, OP_WATCH];
}

/// True for the WATCH acknowledgement `[S, N, ver, OP_WATCH|0x80, status]` (any status);
/// the frames that follow on the push channel are GET_STATE-shaped pushes.
pub fn is_watch_ack(frame: &[u8]) -> bool {
    frame.len() == 5
        && frame[0] == MAGIC0
        && frame[1] == MAGIC1
        && frame[2] == VERSION
        && frame[3] == (OP_WATCH | 0x80)
}

/// Encodes a LOGIN request: `[S, N, ver, OP_LOGIN, id_len:u8, id..., grant[16]]`. The grant is
/// [`Grant::NONE`] for a user without a password. `None` for an id out of its bound or a buffer
/// too short ([`LOGIN_REQ_MAX_LEN`] always fits).
pub fn encode_login_req(user_id: &[u8], grant: &Grant, out: &mut [u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    codec::put_hdr(&mut w, MAGIC0, MAGIC1, VERSION, OP_LOGIN)?;
    w.put_len8_bytes(user_id, 1, MAX_USER_LEN)?;
    w.put_bytes(grant.bytes())?;
    Some(w.pos())
}

/// Decodes a LOGIN request to `(user id, grant)`; fail-closed and exact-length.
pub fn decode_login_req(frame: &[u8]) -> Option<(&[u8], Grant)> {
    let mut r = Reader::new(frame);
    codec::check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, OP_LOGIN)?;
    let user_id = r.take_len8_bytes(1, MAX_USER_LEN)?;
    let grant = Grant::take(&mut r)?;
    r.finish_exact()?;
    Some((user_id, grant))
}

/// Decodes the request opcode from a sessiond request frame.
pub fn decode_request_op(frame: &[u8]) -> Option<u8> {
    crate::codec::request_op(frame, MAGIC0, MAGIC1, VERSION)
}

/// Decodes the GET_STATE response header → `(status, state, active_idx, count)`.
///
/// Response frame:
/// `[S, N, ver, OP_GET_STATE|0x80, status:u8, state:u8, active_idx:u8, count:u8, entries...]`
/// where each entry is
/// `[id_len:u8, id..., name_len:u8, name..., product_len:u8, product...]` (UTF-8).
/// Entry parsing (which needs allocation) lives in the consumer — trailing
/// entry bytes are deliberately NOT length-checked here.
pub fn decode_get_state_header(frame: &[u8]) -> Option<(u8, u8, u8, u8)> {
    let mut r = crate::codec::Reader::new(frame);
    crate::codec::check_hdr(&mut r, MAGIC0, MAGIC1, VERSION, OP_GET_STATE | 0x80)?;
    let status = r.take_u8()?;
    let state = r.take_u8()?;
    let active_idx = r.take_u8()?;
    let count = r.take_u8()?;
    Some((status, state, active_idx, count))
}

/// The active user's id in a GET_STATE-shaped frame (an answer or a push), borrowed from it:
/// empty while nobody is active. `None` = no such frame, or its entries do not hold what its
/// header says.
pub fn decode_active_user(frame: &[u8]) -> Option<&[u8]> {
    let (status, _, active, count) = decode_get_state_header(frame)?;
    if status != STATUS_OK {
        return None;
    }
    if active == NO_ACTIVE_USER {
        return Some(&[]);
    }
    let mut r = crate::codec::Reader::new(frame.get(GET_STATE_BODY_OFFSET..)?);
    for index in 0..count {
        let id = r.take_len8_bytes(1, 255)?;
        if index == active {
            return Some(id);
        }
        r.take_len8_bytes(0, 255)?;
        r.take_len8_bytes(0, 255)?;
    }
    None
}

crate::frames! {
    protocol(magic0 = MAGIC0, magic1 = MAGIC1, version = VERSION);

    /// LOGIN response → `(status, product_id_bytes)`:
    /// `[S, N, ver, OP_LOGIN|0x80, status:u8, product_len:u8, product...]`.
    reply decode decode_login_rsp (op = OP_LOGIN) {
        status: u8,
        product: bytes8(min = 0, max = 255),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_req_golden_and_ack_shape() {
        let mut req = [0u8; 4];
        encode_watch_req(&mut req);
        assert_eq!(req, [b'S', b'N', VERSION, OP_WATCH]);
        assert_eq!(decode_request_op(&req).unwrap(), OP_WATCH);
        assert!(is_watch_ack(&[b'S', b'N', VERSION, OP_WATCH | 0x80, STATUS_OK]));
        // A push (GET_STATE-shaped) is not the ack, and a truncated ack is not one either.
        assert!(!is_watch_ack(&[b'S', b'N', VERSION, OP_GET_STATE | 0x80, STATUS_OK]));
        assert!(!is_watch_ack(&[b'S', b'N', VERSION, OP_WATCH | 0x80]));
    }

    #[test]
    fn get_state_req_golden() {
        let mut req = [0u8; 4];
        encode_get_state(&mut req);
        assert_eq!(req, [b'S', b'N', VERSION, OP_GET_STATE]);
        assert_eq!(decode_request_op(&req).unwrap(), OP_GET_STATE);
    }

    #[test]
    fn get_state_rsp_header_roundtrip() {
        let rsp =
            [b'S', b'N', VERSION, OP_GET_STATE | 0x80, STATUS_OK, STATE_GREETER, NO_ACTIVE_USER, 1];
        assert_eq!(
            decode_get_state_header(&rsp),
            Some((STATUS_OK, STATE_GREETER, NO_ACTIVE_USER, 1))
        );
        // Wrong opcode rejected.
        let bad = [b'S', b'N', VERSION, OP_LOGIN | 0x80, STATUS_OK, 0, 0, 0];
        assert_eq!(decode_get_state_header(&bad), None);
    }

    #[test]
    fn the_active_user_is_read_from_a_push() {
        let push = |active: u8, entries: &[u8]| {
            let mut frame = std::vec::Vec::new();
            frame.extend_from_slice(&[b'S', b'N', VERSION, OP_GET_STATE | 0x80, STATUS_OK]);
            frame.extend_from_slice(&[STATE_ACTIVE, active, 2]);
            frame.extend_from_slice(entries);
            frame
        };
        let users = b"\x02ab\x03Abe\x00\x03cde\x00\x07default";
        assert_eq!(decode_active_user(&push(0, users)), Some(&b"ab"[..]));
        assert_eq!(decode_active_user(&push(1, users)), Some(&b"cde"[..]));
        assert_eq!(decode_active_user(&push(NO_ACTIVE_USER, users)), Some(&b""[..]));
        // An index behind the entries, an entry cut short, the acknowledgement, a refusal.
        assert_eq!(decode_active_user(&push(2, users)), None);
        assert_eq!(decode_active_user(&push(1, &users[..9])), None);
        assert_eq!(decode_active_user(&[b'S', b'N', VERSION, OP_WATCH | 0x80, STATUS_OK]), None);
        let mut refused = push(0, users);
        refused[4] = STATUS_MALFORMED;
        assert_eq!(decode_active_user(&refused), None);
    }

    #[test]
    fn login_roundtrip() {
        let mut req = [0u8; LOGIN_REQ_MAX_LEN];
        let grant = Grant::new([9; GRANT_LEN]);
        let len = encode_login_req(b"ada", &grant, &mut req).unwrap();
        assert_eq!(&req[..8], &[b'S', b'N', VERSION, OP_LOGIN, 3, b'a', b'd', b'a']);
        assert_eq!(&req[8..len], &[9; GRANT_LEN]);
        let Some((user, got)) = decode_login_req(&req[..len]) else { panic!("it must decode") };
        assert!(user == b"ada" && got.bytes() == grant.bytes());
        let len = encode_login_req(&[b'u'; MAX_USER_LEN], &Grant::NONE, &mut req).unwrap();
        assert_eq!(len, LOGIN_REQ_MAX_LEN);
        assert!(decode_login_req(&req).is_some_and(|(_, grant)| grant.is_none()));

        let rsp = [
            b'S',
            b'N',
            VERSION,
            OP_LOGIN | 0x80,
            STATUS_OK,
            7,
            b'd',
            b'e',
            b'f',
            b'a',
            b'u',
            b'l',
            b't',
        ];
        let (status, product) = decode_login_rsp(&rsp).unwrap();
        assert_eq!(status, STATUS_OK);
        assert_eq!(product, b"default");
    }

    #[test]
    fn test_reject_login_v1_frame() {
        // A login that names a user and carries no grant field is not one of this version, under
        // the old number nor under the new one.
        let mut old = std::vec![b'S', b'N', 1, OP_LOGIN, 3, b'a', b'd', b'a'];
        assert!(decode_login_req(&old).is_none());
        old[2] = VERSION;
        assert!(decode_login_req(&old).is_none());
    }

    #[test]
    fn malformed_rejected() {
        // An empty and a too long id are refused at encode time.
        let mut out = [0u8; LOGIN_REQ_MAX_LEN + 8];
        assert_eq!(encode_login_req(b"", &Grant::NONE, &mut out), None);
        assert_eq!(encode_login_req(&[b'u'; MAX_USER_LEN + 1], &Grant::NONE, &mut out), None);
        // Wrong magic rejected.
        assert_eq!(decode_request_op(&[b'X', b'N', VERSION, OP_GET_STATE]), None);
        // Length mismatch in login rsp rejected.
        assert_eq!(decode_login_rsp(&[b'S', b'N', VERSION, OP_LOGIN | 0x80, 0, 9, b'x']), None);
    }

    #[test]
    fn reject_truncation_and_mutation_matrix() {
        let mut req = [0u8; LOGIN_REQ_MAX_LEN];
        let len = encode_login_req(b"ada", &Grant::NONE, &mut req).unwrap();
        crate::codec::testing::assert_reject_matrix(&req[..len], 4, &|f| {
            decode_login_req(f).is_some()
        });
    }
}
