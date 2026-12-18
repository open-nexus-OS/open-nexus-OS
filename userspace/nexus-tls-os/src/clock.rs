// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! `nexus_tls::Clock` from timed: one `OP_GET_WALLTIME` per read, no cache — timed is the clock.
//! "Valid" is timed's verdict (its floor and ceiling, RFC-0131): an RTC anchor and a network
//! anchor both count; unset, unreachable or an answer of another shape is no trusted time.
//! The two frames are built from this file's constants and pinned to timed's own codec by
//! `source/services/fetchd/tests/seams.rs` (a library under `userspace/` links no service).

use core::sync::atomic::{AtomicU32, Ordering};

use nexus_tls::Clock;

use crate::Call;

const NS_PER_S: u64 = 1_000_000_000;

const MAGIC: [u8; 2] = *b"TM";
const VERSION: u8 = 1;
const OP_GET_WALLTIME: u8 = 4;
const OP_RESPONSE: u8 = 0x80;
const STATUS_OK: u8 = 0;
/// `[T, M, ver, op, nonce:u32]`.
const REQ_LEN: usize = 8;
/// `[T, M, ver, op|0x80, status, nonce:u32, epoch_ns:u64]`.
const RSP_LEN: usize = 17;

/// Trusted time for certificate dates, read from timed.
pub struct TimedClock<C> {
    call: C,
    timed: u32,
    nonce: AtomicU32,
}

impl<C: Call> TimedClock<C> {
    /// `timed` is the caller's send slot to the time service.
    pub const fn new(call: C, timed: u32) -> Self {
        Self { call, timed, nonce: AtomicU32::new(1) }
    }
}

impl<C: Call> Clock for TimedClock<C> {
    fn unix_now(&self) -> Option<u64> {
        let nonce = self.nonce.fetch_add(1, Ordering::Relaxed);
        let mut req = [0u8; REQ_LEN];
        req[..4].copy_from_slice(&[MAGIC[0], MAGIC[1], VERSION, OP_GET_WALLTIME]);
        req[4..8].copy_from_slice(&nonce.to_le_bytes());
        let head = [MAGIC[0], MAGIC[1], VERSION, OP_GET_WALLTIME | OP_RESPONSE];
        // Exactly this frame for this nonce; a longer or shorter one is another answer.
        let is_answer =
            |f: &[u8]| f.len() == RSP_LEN && f[..4] == head && f[5..9] == nonce.to_le_bytes();
        let mut rsp = [0u8; RSP_LEN];
        let n = self.call.call(self.timed, &req, &mut rsp, &is_answer)?;
        if n != RSP_LEN || !is_answer(&rsp) || rsp[4] != STATUS_OK {
            return None;
        }
        let mut epoch_ns = [0u8; 8];
        epoch_ns.copy_from_slice(&rsp[9..17]);
        Some(u64::from_le_bytes(epoch_ns) / NS_PER_S)
    }
}
