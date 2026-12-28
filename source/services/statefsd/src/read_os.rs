// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", feature = "os-lite"))]

//! CONTEXT: The read ops of statefsd (`GET`, `LIST`, `LIST_FROM`) and
//! `CHECKPOINT`, served through the read gate (RFC-0139, `read_gate.rs`):
//! the capability first, then what the backing allows, then the engine.
//! The backing is read from the engine's device per request. Also the
//! mount step for the disk's store (`after_mount.rs` with the UART and
//! the audit trail as sinks). Split from `os_lite.rs` (structure ratchet).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the decisions in tests/read_gate_contract.rs and
//!   tests/after_mount_contract.rs; this glue on the QEMU ladder.

use alloc::vec::Vec;

use statefs::envelope::PolicyClass;
use statefs::protocol as proto;
use statefs::{JournalEngine, LostIntervals, StatefsError};

use crate::emit_os::{
    emit_access_denied, emit_audit, emit_compaction_done, emit_compaction_verify_failed,
    emit_envelope_denied, emit_line,
};
use crate::hardening;
use crate::os_lite::{
    envelope_mac_key, policy_allows, policyd_allows, resolve_key, Backend, Hardening, CAP_BOOT,
    CAP_KEYSTORE, MAX_INLINE_VALUE_BYTES,
};
use crate::read_gate::{self, Backing, GetAnswer, RefusalLatch};
use crate::upgrade_window::UpgradeState;

// A list answer is one IPC frame.
const _: () = assert!(proto::MAX_LIST_RESPONSE_BYTES <= nexus_abi::IPC_PAYLOAD_MAX);

/// What reads remember across requests: the key ranges a damaged block
/// may have taken (merged at every mount, kept until the process ends)
/// and which refusal lines were printed.
#[derive(Default)]
pub(crate) struct ReadState {
    pub(crate) lost: LostIntervals,
    latch: RefusalLatch,
}

impl ReadState {
    fn refused(&mut self, status: u8) {
        if let Some(line) = self.latch.line_for(status) {
            emit_line(line);
        }
    }
}

/// The backing of the engine that answers now: read from its device.
pub(crate) fn backing(engine: &JournalEngine<Backend>, window: &UpgradeState) -> Backing {
    Backing::of(matches!(engine.device(), Backend::Remote(_)), window.wants_upgrade())
}

/// The mount step, for the disk's store only (a RAM engine is no store).
pub(crate) fn after_mount(engine: &mut JournalEngine<Backend>, lost: &mut LostIntervals) {
    if !matches!(engine.device(), Backend::Remote(_)) {
        return;
    }
    let _ =
        crate::after_mount::after_mount(engine, lost, &mut |line| emit_line(line), &mut |record| {
            emit_audit(record)
        });
}

pub(crate) fn handle_get(
    engine: &mut JournalEngine<Backend>,
    hard: &mut Hardening,
    reads: &mut ReadState,
    backing: Backing,
    sender_service_id: u64,
    key: &str,
    nonce: Option<u64>,
) -> Vec<u8> {
    let key = &*resolve_key(sender_service_id, key);
    if !policy_allows(sender_service_id, proto::OP_GET, key) {
        emit_access_denied(key, sender_service_id);
        return proto::encode_get_response_with_nonce(proto::STATUS_ACCESS_DENIED, &[], nonce);
    }
    let found = engine.get(key);
    let answer = match &found {
        Ok(_) => read_gate::decide_get(backing, key, true, &reads.lost),
        Err(StatefsError::NotFound) => read_gate::decide_get(backing, key, false, &reads.lost),
        Err(_) if backing == Backing::Waiting => GetAnswer::Unavailable,
        Err(err) => {
            return proto::encode_get_response_with_nonce(
                proto::status_from_error(*err),
                &[],
                nonce,
            )
        }
    };
    let value = match (answer.refusal(), found) {
        (None, Ok(value)) => value,
        (status, _) => {
            // `Serve` without a value cannot happen; if it ever did, the
            // answer must not be "not found".
            let status = status.unwrap_or(proto::STATUS_IO_ERROR);
            reads.refused(status);
            return proto::encode_get_response_with_nonce(status, &[], nonce);
        }
    };
    // TASK-0025: a stored value whose envelope fails its policy class (or
    // whose seq is below the replay-fed high-water mark) is never served.
    let mac_key = if hardening::policy_class_for(key) == PolicyClass::Authenticated {
        envelope_mac_key(engine, &mut hard.key)
    } else {
        None
    };
    if let Err(err) = hardening::verify_get(key, &value, mac_key, &hard.tracker) {
        let status = proto::status_from_error(err);
        emit_envelope_denied(key, status);
        return proto::encode_get_response_with_nonce(status, &[], nonce);
    }
    if value.len() > MAX_INLINE_VALUE_BYTES {
        proto::encode_get_response_with_nonce(proto::STATUS_VALUE_TOO_LARGE, &[], nonce)
    } else {
        proto::encode_get_response_with_nonce(proto::STATUS_OK, &value, nonce)
    }
}

/// One list request: `LIST` (`after` empty) or `LIST_FROM`.
pub(crate) struct ListQuery<'a> {
    /// The op the answer carries.
    pub(crate) op: u8,
    pub(crate) prefix: &'a str,
    pub(crate) after: &'a str,
    pub(crate) limit: u16,
    pub(crate) nonce: Option<u64>,
}

pub(crate) fn handle_list(
    engine: &JournalEngine<Backend>,
    reads: &mut ReadState,
    backing: Backing,
    sender_service_id: u64,
    query: ListQuery<'_>,
) -> Vec<u8> {
    let ListQuery { op, prefix, after, limit, nonce } = query;
    let page = |status: u8, keys: &[alloc::string::String], more: bool| {
        proto::encode_list_page(op, status, keys, more, proto::MAX_LIST_RESPONSE_BYTES, nonce)
    };
    if !policy_allows(sender_service_id, proto::OP_LIST, prefix) {
        emit_access_denied(prefix, sender_service_id);
        return page(proto::STATUS_ACCESS_DENIED, &[], false);
    }
    if let Some(status) = read_gate::decide_list(backing) {
        reads.refused(status);
        return page(status, &[], false);
    }
    match engine.list_after(prefix, after, usize::from(limit)) {
        Ok((keys, more)) => page(proto::STATUS_OK, &keys, more),
        Err(err) => page(proto::status_from_error(err), &[], false),
    }
}

/// `CHECKPOINT`: compact now; `OK` only after the result was read back.
pub(crate) fn handle_checkpoint(
    engine: &mut JournalEngine<Backend>,
    backing: Backing,
    sender_service_id: u64,
    nonce: Option<u64>,
) -> Vec<u8> {
    let allowed = policyd_allows(sender_service_id, CAP_KEYSTORE.as_bytes())
        || policyd_allows(sender_service_id, CAP_BOOT.as_bytes());
    let status = match read_gate::decide_checkpoint(allowed, backing, engine.open_txns()) {
        Some(status) => {
            if status == proto::STATUS_ACCESS_DENIED {
                emit_access_denied("/state (checkpoint)", sender_service_id);
            }
            status
        }
        None => match read_gate::checkpoint_now(engine) {
            Ok(stats) => {
                emit_compaction_done(stats.generation, stats.entries);
                proto::STATUS_OK
            }
            Err(status) => {
                emit_compaction_verify_failed();
                status
            }
        },
    };
    proto::encode_status_response_with_nonce(proto::OP_CHECKPOINT, status, nonce)
}
