// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: keystored's key-value ops (os-lite): PUT, GET and DEL of a sender's own keys
//!   (moved out of os_stub.rs)
//! OWNERS: @runtime
//! STATUS: Experimental — the proof harness is its only caller; a secret belongs into the vault
//!   (RFC-0138)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `SELFTEST: keystored v1 ok`, `SELFTEST: keystored capmove ok`
//!
//! SECURITY INVARIANTS:
//! - Keys are scoped to the kernel-provided `sender_service_id`
//!
//! ADR: docs/adr/0017-service-architecture.md

use alloc::vec::Vec;

use crate::os_stub::{rsp, status_from_statefs_error};
use crate::protocol::{
    MAX_KEY_LEN, MAX_VAL_LEN, OP_DEL, OP_GET, OP_PUT, STATUS_MALFORMED, STATUS_NOT_FOUND,
    STATUS_OK, STATUS_TOO_LARGE, STATUS_UNSUPPORTED,
};
use crate::store_os::KeyStore;

/// The key and the value of `[K, S, ver, op, key_len:u8, val_len:u16le, key..., val...]`, or the
/// status to answer.
fn fields(frame: &[u8]) -> Result<(&[u8], &[u8]), u8> {
    let (head, rest) = frame.split_first_chunk::<7>().ok_or(STATUS_MALFORMED)?;
    let key_len = usize::from(head[4]);
    let val_len = usize::from(u16::from_le_bytes([head[5], head[6]]));
    if key_len > MAX_KEY_LEN || val_len > MAX_VAL_LEN {
        return Err(STATUS_TOO_LARGE);
    }
    if key_len == 0 || rest.len() != key_len + val_len {
        return Err(STATUS_MALFORMED);
    }
    Ok(rest.split_at(key_len))
}

/// Answers PUT, GET and DEL; any other op is one keystored does not have.
pub(crate) fn handle(store: &mut KeyStore, sender: u64, op: u8, frame: &[u8]) -> Vec<u8> {
    let (key, val) = match fields(frame) {
        Ok(fields) => fields,
        Err(status) => return rsp(op, status, &[]),
    };
    let done = match op {
        OP_PUT => store.put(sender, key, val).map(|()| Some(Vec::new())),
        OP_GET => store.get(sender, key),
        OP_DEL => store.delete(sender, key).map(|was| was.then(Vec::new)),
        _ => return rsp(op, STATUS_UNSUPPORTED, &[]),
    };
    match done {
        Ok(Some(value)) => rsp(op, STATUS_OK, &value),
        Ok(None) => rsp(op, STATUS_NOT_FOUND, &[]),
        Err(err) => rsp(op, status_from_statefs_error(err), &[]),
    }
}

/// `true` for the selftest's `OP_GET capmove.miss` probe (a well-formed frame only).
pub(crate) fn is_capmove_miss_get(frame: &[u8]) -> bool {
    crate::protocol::is_valid_header(frame)
        && frame[3] == OP_GET
        && fields(frame).is_ok_and(|(key, _)| key == b"capmove.miss")
}
