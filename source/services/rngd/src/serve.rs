// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: rngd's wire, served from the pipeline (ADR-0108 §6; wire v1 unchanged). Frame
//! validation, the `GET_ENTROPY` answer and the reply encoders, pure and shared by host and
//! OS: bounds before policy, policy (the kernel's `sender_service_id`, never a payload string)
//! before the generator, and a generator that cannot answer is `STATUS_UNAVAILABLE` with an
//! empty value — never a zero buffer. `SEED_SWAP_KEY` stays in the OS half (a syscall) but
//! takes its key from the same `Pipeline::fill`.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Stable wire (v1)
//! TEST_COVERAGE: tests/pipeline.rs (through-test to a reply, before-seed and unchanged-wire
//!   rejects)

use alloc::vec::Vec;

use crate::pipeline::Pipeline;
use crate::protocol::*;
use crate::secret::wipe;
use crate::source::Source;
use crate::MAX_ENTROPY_BYTES;

/// A frame's header, checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// `GET_ENTROPY` (length not yet checked).
    GetEntropy,
    /// `SEED_SWAP_KEY` (length not yet checked).
    SeedSwapKey,
    /// Not ours: the reply to send as is.
    Malformed { op: u8 },
}

/// Magic, version and op of `frame`.
pub fn classify(frame: &[u8]) -> Frame {
    if frame.len() < MIN_FRAME_LEN || frame[0] != MAGIC0 || frame[1] != MAGIC1 {
        return Frame::Malformed { op: OP_GET_ENTROPY };
    }
    let op = frame[3];
    if frame[2] != VERSION {
        return Frame::Malformed { op };
    }
    match op {
        OP_GET_ENTROPY => Frame::GetEntropy,
        OP_SEED_SWAP_KEY => Frame::SeedSwapKey,
        _ => Frame::Malformed { op },
    }
}

/// The answer to one `GET_ENTROPY` frame: bounds, then `allowed(sender, cap)`, then the
/// generator (which never waits on the device). `None` = no pipeline yet (the device window
/// or the tree not granted yet, or no source at all): `STATUS_UNAVAILABLE`.
pub fn get_entropy<S: Source>(
    sender_service_id: u64,
    frame: &[u8],
    allowed: impl FnOnce(u64, &[u8]) -> bool,
    pipeline: Option<&mut Pipeline<S>>,
) -> Vec<u8> {
    // [MAGIC0, MAGIC1, VERSION, OP, nonce:u32le, n:u16le]
    if frame.len() != GET_ENTROPY_REQ_LEN {
        return rsp(OP_GET_ENTROPY, STATUS_MALFORMED, &[]);
    }
    let nonce = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    let n = u16::from_le_bytes([frame[8], frame[9]]) as usize;
    if n == 0 || n > MAX_ENTROPY_BYTES {
        return rsp_with_nonce(OP_GET_ENTROPY, STATUS_OVERSIZED, nonce, &[]);
    }
    if !allowed(sender_service_id, CAP_RNG_ENTROPY) {
        return rsp_with_nonce(OP_GET_ENTROPY, STATUS_DENIED, nonce, &[]);
    }
    let mut out = [0u8; MAX_ENTROPY_BYTES];
    let served = pipeline.is_some_and(|p| p.fill(&mut out[..n]).is_ok());
    let reply = if served {
        rsp_with_nonce(OP_GET_ENTROPY, STATUS_OK, nonce, &out[..n])
    } else {
        rsp_with_nonce(OP_GET_ENTROPY, STATUS_UNAVAILABLE, nonce, &[])
    };
    wipe(&mut out);
    reply
}

/// `[MAGIC0, MAGIC1, VERSION, OP|0x80, STATUS, value...]`
pub fn rsp(op: u8, status: u8, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + value.len());
    out.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, op | OP_RESPONSE, status]);
    out.extend_from_slice(value);
    out
}

/// `[MAGIC0, MAGIC1, VERSION, OP|0x80, STATUS, nonce:u32le, value...]`
pub fn rsp_with_nonce(op: u8, status: u8, nonce: u32, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + value.len());
    out.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, op | OP_RESPONSE, status]);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(value);
    out
}
