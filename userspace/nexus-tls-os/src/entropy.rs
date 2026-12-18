// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! `nexus_tls::Entropy` from rngd: one `OP_GET_ENTROPY` per chunk of at most [`ENTROPY_CHUNK`]
//! bytes. The frame is built from this file's constants and pinned to `rngd::protocol` by
//! `source/services/fetchd/tests/seams.rs` (a library under `userspace/` links no service).

use core::sync::atomic::{AtomicU32, Ordering};

use nexus_tls::{Entropy, EntropyError};
use zeroize::Zeroize;

use crate::Call;

/// Bytes one request may ask for (rngd's `MAX_ENTROPY_BYTES`).
pub const ENTROPY_CHUNK: usize = 256;

const MAGIC: [u8; 2] = *b"RG";
const VERSION: u8 = 1;
const OP_GET_ENTROPY: u8 = 1;
const OP_RESPONSE: u8 = 0x80;
const STATUS_OK: u8 = 0;
/// `[R, G, ver, op, nonce:u32, n:u16]`.
const REQ_LEN: usize = 10;
/// `[R, G, ver, op|0x80, status, nonce:u32]`, then the bytes.
const RSP_HEAD: usize = 9;

/// Entropy for a TLS handshake, drawn from rngd per fill.
pub struct RngdEntropy<C> {
    call: C,
    rngd: u32,
    nonce: AtomicU32,
}

impl<C: Call> RngdEntropy<C> {
    /// `rngd` is the caller's send slot to the entropy service.
    pub const fn new(call: C, rngd: u32) -> Self {
        Self { call, rngd, nonce: AtomicU32::new(1) }
    }

    /// One chunk: every byte of `out` from one answer, or an error with `out` untouched.
    fn chunk(&self, out: &mut [u8]) -> Result<(), EntropyError> {
        let nonce = self.nonce.fetch_add(1, Ordering::Relaxed);
        let mut req = [0u8; REQ_LEN];
        req[..4].copy_from_slice(&[MAGIC[0], MAGIC[1], VERSION, OP_GET_ENTROPY]);
        req[4..8].copy_from_slice(&nonce.to_le_bytes());
        req[8..10].copy_from_slice(&(out.len() as u16).to_le_bytes());
        let mut rsp = [0u8; RSP_HEAD + ENTROPY_CHUNK];
        let head = [MAGIC[0], MAGIC[1], VERSION, OP_GET_ENTROPY | OP_RESPONSE];
        let is_answer =
            |f: &[u8]| f.len() >= RSP_HEAD && f[..4] == head && f[5..9] == nonce.to_le_bytes();
        let got = self.call.call(self.rngd, &req, &mut rsp, &is_answer);
        // Exactly the bytes asked for, under `OK`, for this nonce — anything else is no entropy.
        let ok = got == Some(RSP_HEAD + out.len()) && is_answer(&rsp) && rsp[4] == STATUS_OK;
        if ok {
            out.copy_from_slice(&rsp[RSP_HEAD..RSP_HEAD + out.len()]);
        }
        rsp.zeroize();
        ok.then_some(()).ok_or(EntropyError)
    }
}

impl<C: Call> Entropy for RngdEntropy<C> {
    fn fill(&self, out: &mut [u8]) -> Result<(), EntropyError> {
        let mut filled = 0;
        while filled < out.len() {
            let end = out.len().min(filled + ENTROPY_CHUNK);
            if self.chunk(&mut out[filled..end]).is_err() {
                // Never partial: what earlier chunks wrote goes too.
                out.zeroize();
                return Err(EntropyError);
            }
            filled = end;
        }
        Ok(())
    }
}
