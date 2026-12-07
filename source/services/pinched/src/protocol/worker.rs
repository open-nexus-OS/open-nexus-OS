// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what the broker and its worker process say to each other (RFC-0122 §5): the
//! record of the job to run, written into the worker's control object before its fence
//! advances, and the worker's answer on the done endpoint.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `protocol::tests`; tests/contract.rs

use super::{head, op_of, u32_at, EVENT, OP_SUBMIT, PARAMS_MAX};

/// The record of the job a worker runs, in its control object (RFC-0122 §5): the broker writes
/// it, then advances the wake fence to `seq`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerJob {
    pub seq: u32,
    pub kind: u8,
    /// The client's number of the job's source (0: none) and the bytes of it that count.
    pub source: u32,
    pub source_len: u32,
    /// Changes whenever the client registers bytes under a number again: a worker that kept
    /// a source's bytes knows them stale.
    pub source_serial: u32,
    pub params: [u8; PARAMS_MAX],
    pub params_len: u8,
}

impl WorkerJob {
    pub const LEN: usize = 64;

    #[must_use]
    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0..4].copy_from_slice(&self.seq.to_le_bytes());
        out[4] = self.kind;
        out[5] = self.params_len;
        out[8..12].copy_from_slice(&self.source.to_le_bytes());
        out[12..16].copy_from_slice(&self.source_len.to_le_bytes());
        out[16..20].copy_from_slice(&self.source_serial.to_le_bytes());
        out[24..24 + PARAMS_MAX].copy_from_slice(&self.params);
        out
    }

    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::LEN || usize::from(bytes[5]) > PARAMS_MAX {
            return None;
        }
        let mut params = [0u8; PARAMS_MAX];
        params.copy_from_slice(&bytes[24..24 + PARAMS_MAX]);
        Some(Self {
            seq: u32_at(bytes, 0)?,
            kind: bytes[4],
            params_len: bytes[5],
            source: u32_at(bytes, 8)?,
            source_len: u32_at(bytes, 12)?,
            source_serial: u32_at(bytes, 16)?,
            params,
        })
    }

    #[must_use]
    pub fn params(&self) -> &[u8] {
        &self.params[..usize::from(self.params_len)]
    }
}

/// A worker's answer on the done endpoint: `[head(SUBMIT | EVENT), seq, status, a, b,
/// run_us]` — the job's header is written before it is sent.
pub const WORKER_DONE_LEN: usize = 24;

#[must_use]
pub fn encode_worker_done(
    seq: u32,
    status: u32,
    a: u32,
    b: u32,
    run_us: u32,
) -> [u8; WORKER_DONE_LEN] {
    let mut out = [0u8; WORKER_DONE_LEN];
    out[..4].copy_from_slice(&head(OP_SUBMIT | EVENT));
    for (i, value) in [seq, status, a, b, run_us].iter().enumerate() {
        out[4 + i * 4..8 + i * 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

/// `(seq, status, a, b, run_us)` of a worker's answer.
#[must_use]
pub fn decode_worker_done(frame: &[u8]) -> Option<(u32, u32, u32, u32, u32)> {
    if frame.len() != WORKER_DONE_LEN || op_of(frame) != Some(OP_SUBMIT | EVENT) {
        return None;
    }
    Some((
        u32_at(frame, 4)?,
        u32_at(frame, 8)?,
        u32_at(frame, 12)?,
        u32_at(frame, 16)?,
        u32_at(frame, 20)?,
    ))
}
