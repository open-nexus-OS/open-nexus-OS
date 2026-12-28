// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: StateFS IPC protocol framing (statefsd wire v1 + nonce v2)
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Stable (v1.0) — wire bytes are a service contract
//! TEST_COVERAGE: Exercised by statefsd contract tests + envelope tests
//!
//! Moved verbatim out of `lib.rs` (TASK-0026 structure split); the module
//! path `statefs::protocol` is unchanged. RFC-0139 appended ops 13
//! (`LIST_FROM`) and 14 (`CHECKPOINT`), statuses 13 and 14, and one
//! trailing byte `more` on a list answer (`protocol::list`).

use alloc::vec;
use alloc::vec::Vec;
use core::str;

use super::{StatefsError, MAX_KEY_LEN, MAX_VALUE_SIZE};

/// The list ops and their answers (ops 4 and 13).
pub mod list;
/// Transaction wire ops (TASK-0026 step 4; appended opcodes 7–10).
pub mod txn;

pub use list::{
    decode_list_page, decode_list_response, encode_list_from_request, encode_list_page,
    encode_list_request, encode_list_response, encode_list_response_with_nonce,
    MAX_LIST_RESPONSE_BYTES,
};

pub const MAGIC0: u8 = b'S';
pub const MAGIC1: u8 = b'F';
pub const VERSION: u8 = 1;
pub const VERSION_V2: u8 = 2;

pub const OP_PUT: u8 = 1;
pub const OP_GET: u8 = 2;
pub const OP_DEL: u8 = 3;
pub const OP_LIST: u8 = 4;
pub const OP_SYNC: u8 = 5;
pub const OP_REOPEN: u8 = 6;
// TASK-0051: expose the shipped fsck engine as ops (11/12; 7..=10 are the
// txn ops in `protocol::txn`). CHECK is read-only; REPAIR is the engine's
// append-only orphan-abort pass, quiesce-gated (`STATUS_BUSY` while
// transactions are open).
pub const OP_FSCK_CHECK: u8 = 11;
pub const OP_FSCK_REPAIR: u8 = 12;
/// RFC-0139: `List` behind a key, so a list longer than one answer is read whole.
pub const OP_LIST_FROM: u8 = 13;
/// RFC-0139: compact now. `STATUS_OK` = every key is in both regions of the disk, and one
/// damaged block takes none of them. For the owners of keys that must not vanish.
pub const OP_CHECKPOINT: u8 = 14;

pub const STATUS_OK: u8 = 0;
pub const STATUS_NOT_FOUND: u8 = 1;
pub const STATUS_ACCESS_DENIED: u8 = 2;
pub const STATUS_VALUE_TOO_LARGE: u8 = 3;
pub const STATUS_KEY_TOO_LONG: u8 = 4;
pub const STATUS_INVALID_KEY: u8 = 5;
pub const STATUS_MALFORMED: u8 = 6;
pub const STATUS_IO_ERROR: u8 = 7;
pub const STATUS_UNSUPPORTED: u8 = 8;
pub const STATUS_INTEGRITY_VIOLATION: u8 = 9;
pub const STATUS_ROLLBACK_DETECTED: u8 = 10;
/// TASK-0051: quiesce gate — the store has open transactions; retry later.
pub const STATUS_BUSY: u8 = 11;
/// RFC-0072 amendment (TASK-0043): the put would exceed the subject's hard
/// byte quota — `EDQUOTA` on the VFS surface. Appended, never renumbered.
pub const STATUS_QUOTA_EXCEEDED: u8 = 12;
/// RFC-0139: the store that could know has not answered (the disk is not mounted). Never read it
/// as "no such key".
pub const STATUS_UNAVAILABLE: u8 = 13;
/// RFC-0139: the key may have been in a block that is gone. Never read it as "no such key".
pub const STATUS_DAMAGED: u8 = 14;

pub const MAX_LIST_LIMIT: u16 = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request<'a> {
    Put { key: &'a str, value: &'a [u8] },
    Get { key: &'a str },
    Delete { key: &'a str },
    List { prefix: &'a str, limit: u16 },
    Sync,
    Reopen,
}

/// RFC-0139 ops that statefsd serves to local callers only. They are not
/// part of [`Request`] on purpose: whoever decodes with `decode_request`
/// (the remote gateway) keeps answering `UNSUPPORTED` for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalRequest<'a> {
    /// `List` behind the key `after` (empty = from the start).
    ListFrom { prefix: &'a str, after: &'a str, limit: u16 },
    /// Compact now; `OK` = every key lies in both regions of the disk.
    Checkpoint,
}

/// True for the ops of [`LocalRequest`].
#[must_use]
pub fn is_local_op(op: u8) -> bool {
    matches!(op, OP_LIST_FROM | OP_CHECKPOINT)
}

/// An op without a payload: any byte behind the header is malformed.
fn bare<T>(payload: &[u8], request: T) -> Result<T, u8> {
    if payload.is_empty() {
        Ok(request)
    } else {
        Err(STATUS_MALFORMED)
    }
}

/// Split a frame of either version into op, nonce and payload.
fn split(frame: &[u8]) -> Result<(u8, Option<u64>, &[u8]), u8> {
    if frame.len() < 4 || frame[0] != MAGIC0 || frame[1] != MAGIC1 {
        return Err(STATUS_MALFORMED);
    }
    match frame[2] {
        VERSION => Ok((frame[3], None, &frame[4..])),
        VERSION_V2 => {
            if frame.len() < 12 {
                return Err(STATUS_MALFORMED);
            }
            let mut nb = [0u8; 8];
            nb.copy_from_slice(&frame[4..12]);
            Ok((frame[3], Some(u64::from_le_bytes(nb)), &frame[12..]))
        }
        _ => Err(STATUS_MALFORMED),
    }
}

/// Decode a request and (optionally) a trailing u64 nonce (little-endian).
///
/// Backward compatible:
/// - If the frame matches the v1 shape exactly, nonce is `None`.
pub fn decode_request_with_nonce(frame: &[u8]) -> Result<(Request<'_>, Option<u64>), u8> {
    let (op, nonce, payload) = split(frame)?;
    let request = match op {
        OP_PUT => decode_put_payload(payload),
        OP_GET => decode_key_only_payload(payload).map(|key| Request::Get { key }),
        OP_DEL => decode_key_only_payload(payload).map(|key| Request::Delete { key }),
        OP_LIST => list::decode_list_payload(payload),
        OP_SYNC => bare(payload, Request::Sync),
        OP_REOPEN => bare(payload, Request::Reopen),
        _ => Err(STATUS_UNSUPPORTED),
    }?;
    Ok((request, nonce))
}

/// Decode an op of [`LocalRequest`] (ops 13 and 14) with its nonce.
pub fn decode_local_request_with_nonce(
    frame: &[u8],
) -> Result<(LocalRequest<'_>, Option<u64>), u8> {
    let (op, nonce, payload) = split(frame)?;
    let request = match op {
        OP_LIST_FROM => list::decode_list_from_payload(payload),
        OP_CHECKPOINT => bare(payload, LocalRequest::Checkpoint),
        _ => Err(STATUS_UNSUPPORTED),
    }?;
    Ok((request, nonce))
}

pub fn decode_request(frame: &[u8]) -> Result<Request<'_>, u8> {
    decode_request_with_nonce(frame).map(|(r, _)| r)
}

pub fn encode_status_response(op: u8, status: u8) -> Vec<u8> {
    vec![MAGIC0, MAGIC1, VERSION, op | 0x80, status]
}

pub fn encode_status_response_with_nonce(op: u8, status: u8, nonce: Option<u64>) -> Vec<u8> {
    if let Some(n) = nonce {
        let mut out = Vec::with_capacity(13);
        out.push(MAGIC0);
        out.push(MAGIC1);
        out.push(VERSION_V2);
        out.push(op | 0x80);
        out.push(status);
        out.extend_from_slice(&n.to_le_bytes());
        out
    } else {
        encode_status_response(op, status)
    }
}

pub fn encode_get_response(status: u8, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + value.len());
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(OP_GET | 0x80);
    out.push(status);
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value);
    out
}

pub fn encode_get_response_with_nonce(status: u8, value: &[u8], nonce: Option<u64>) -> Vec<u8> {
    if let Some(n) = nonce {
        let mut out = Vec::with_capacity(17 + value.len());
        out.push(MAGIC0);
        out.push(MAGIC1);
        out.push(VERSION_V2);
        out.push(OP_GET | 0x80);
        out.push(status);
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&(value.len() as u32).to_le_bytes());
        out.extend_from_slice(value);
        out
    } else {
        encode_get_response(status, value)
    }
}

pub fn decode_status_response(expected_op: u8, frame: &[u8]) -> Result<u8, StatefsError> {
    if frame.len() < 5 || frame[0] != MAGIC0 || frame[1] != MAGIC1 {
        return Err(StatefsError::Corrupted);
    }
    if frame[3] != (expected_op | 0x80) {
        return Err(StatefsError::Corrupted);
    }
    match frame[2] {
        VERSION => Ok(frame[4]),
        VERSION_V2 => {
            if frame.len() < 13 {
                return Err(StatefsError::Corrupted);
            }
            Ok(frame[4])
        }
        _ => Err(StatefsError::Corrupted),
    }
}

pub fn decode_get_response(frame: &[u8]) -> Result<Vec<u8>, StatefsError> {
    if frame.len() < 9 || frame[0] != MAGIC0 || frame[1] != MAGIC1 {
        return Err(StatefsError::Corrupted);
    }
    if frame[3] != (OP_GET | 0x80) {
        return Err(StatefsError::Corrupted);
    }
    match frame[2] {
        VERSION => {
            if frame.len() < 9 {
                return Err(StatefsError::Corrupted);
            }
            let status = frame[4];
            if status != STATUS_OK {
                return Err(error_from_status(status));
            }
            let val_len = u32::from_le_bytes([frame[5], frame[6], frame[7], frame[8]]) as usize;
            if val_len > MAX_VALUE_SIZE || frame.len() != 9 + val_len {
                return Err(StatefsError::Corrupted);
            }
            Ok(frame[9..9 + val_len].to_vec())
        }
        VERSION_V2 => {
            if frame.len() < 17 {
                return Err(StatefsError::Corrupted);
            }
            let status = frame[4];
            if status != STATUS_OK {
                return Err(error_from_status(status));
            }
            let val_len = u32::from_le_bytes([frame[13], frame[14], frame[15], frame[16]]) as usize;
            if val_len > MAX_VALUE_SIZE || frame.len() != 17 + val_len {
                return Err(StatefsError::Corrupted);
            }
            Ok(frame[17..17 + val_len].to_vec())
        }
        _ => Err(StatefsError::Corrupted),
    }
}

pub fn encode_put_request(key: &str, value: &[u8]) -> Result<Vec<u8>, StatefsError> {
    if key.len() > MAX_KEY_LEN {
        return Err(StatefsError::KeyTooLong);
    }
    if value.len() > MAX_VALUE_SIZE {
        return Err(StatefsError::ValueTooLarge);
    }
    let mut out = Vec::with_capacity(10 + key.len() + value.len());
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(OP_PUT);
    out.extend_from_slice(&(key.len() as u16).to_le_bytes());
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(key.as_bytes());
    out.extend_from_slice(value);
    Ok(out)
}

pub fn encode_key_only_request(op: u8, key: &str) -> Result<Vec<u8>, StatefsError> {
    if key.len() > MAX_KEY_LEN {
        return Err(StatefsError::KeyTooLong);
    }
    let mut out = Vec::with_capacity(6 + key.len());
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(op);
    out.extend_from_slice(&(key.len() as u16).to_le_bytes());
    out.extend_from_slice(key.as_bytes());
    Ok(out)
}

pub fn encode_sync_request() -> Vec<u8> {
    vec![MAGIC0, MAGIC1, VERSION, OP_SYNC]
}

pub fn encode_reopen_request() -> Vec<u8> {
    vec![MAGIC0, MAGIC1, VERSION, OP_REOPEN]
}

pub fn encode_checkpoint_request() -> Vec<u8> {
    vec![MAGIC0, MAGIC1, VERSION, OP_CHECKPOINT]
}

pub fn status_from_error(err: StatefsError) -> u8 {
    match err {
        StatefsError::NotFound => STATUS_NOT_FOUND,
        StatefsError::AccessDenied => STATUS_ACCESS_DENIED,
        StatefsError::ValueTooLarge => STATUS_VALUE_TOO_LARGE,
        StatefsError::KeyTooLong => STATUS_KEY_TOO_LONG,
        StatefsError::InvalidKey => STATUS_INVALID_KEY,
        StatefsError::IoError => STATUS_IO_ERROR,
        StatefsError::Corrupted => STATUS_MALFORMED,
        StatefsError::ReplayLimitExceeded => STATUS_IO_ERROR,
        StatefsError::IntegrityViolation => STATUS_INTEGRITY_VIOLATION,
        StatefsError::RollbackDetected => STATUS_ROLLBACK_DETECTED,
        StatefsError::QuotaExceeded => STATUS_QUOTA_EXCEEDED,
        StatefsError::Busy => STATUS_BUSY,
        StatefsError::Unavailable => STATUS_UNAVAILABLE,
        StatefsError::Damaged => STATUS_DAMAGED,
    }
}

pub fn error_from_status(status: u8) -> StatefsError {
    match status {
        STATUS_NOT_FOUND => StatefsError::NotFound,
        STATUS_ACCESS_DENIED => StatefsError::AccessDenied,
        STATUS_VALUE_TOO_LARGE => StatefsError::ValueTooLarge,
        STATUS_KEY_TOO_LONG => StatefsError::KeyTooLong,
        STATUS_INVALID_KEY => StatefsError::InvalidKey,
        STATUS_IO_ERROR => StatefsError::IoError,
        STATUS_MALFORMED | STATUS_UNSUPPORTED => StatefsError::Corrupted,
        STATUS_INTEGRITY_VIOLATION => StatefsError::IntegrityViolation,
        STATUS_ROLLBACK_DETECTED => StatefsError::RollbackDetected,
        STATUS_QUOTA_EXCEEDED => StatefsError::QuotaExceeded,
        // Quiesce (fsck): transient — it used to fall into `Corrupted`, which
        // keystored reported as MALFORMED and the selftest as a keygen FAIL.
        STATUS_BUSY => StatefsError::Busy,
        STATUS_UNAVAILABLE => StatefsError::Unavailable,
        STATUS_DAMAGED => StatefsError::Damaged,
        _ => StatefsError::Corrupted,
    }
}

fn decode_put_payload(payload: &[u8]) -> Result<Request<'_>, u8> {
    // payload: key_len:u16, val_len:u32, key, value
    if payload.len() < 6 {
        return Err(STATUS_MALFORMED);
    }
    let key_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    let val_len = u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]) as usize;
    if key_len == 0 {
        return Err(STATUS_MALFORMED);
    }
    if key_len > MAX_KEY_LEN {
        return Err(STATUS_KEY_TOO_LONG);
    }
    if val_len > MAX_VALUE_SIZE {
        return Err(STATUS_VALUE_TOO_LARGE);
    }
    let expected = 6usize.saturating_add(key_len).saturating_add(val_len);
    if payload.len() != expected {
        return Err(STATUS_MALFORMED);
    }
    let key_start = 6;
    let key_end = key_start + key_len;
    let key = str::from_utf8(&payload[key_start..key_end]).map_err(|_| STATUS_MALFORMED)?;
    let value = &payload[key_end..expected];
    Ok(Request::Put { key, value })
}

fn decode_key_only_payload(payload: &[u8]) -> Result<&str, u8> {
    // payload: key_len:u16, key
    if payload.len() < 2 {
        return Err(STATUS_MALFORMED);
    }
    let key_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    if key_len == 0 {
        return Err(STATUS_MALFORMED);
    }
    if key_len > MAX_KEY_LEN {
        return Err(STATUS_KEY_TOO_LONG);
    }
    let expected = 2usize.saturating_add(key_len);
    if payload.len() != expected {
        return Err(STATUS_MALFORMED);
    }
    let key_start = 2;
    let key_end = key_start + key_len;
    str::from_utf8(&payload[key_start..key_end]).map_err(|_| STATUS_MALFORMED)
}
