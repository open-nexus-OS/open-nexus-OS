// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The ONE rngd client of a service: random bytes over its declared route, one exchange
//!   (the answer is matched by its nonce, `exchange` — no clock). rngd asks policyd whether the
//!   caller holds `rng.entropy`; this side carries no authority.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below; the exchange by every QEMU lane (keystored's device key)
//!
//! INVARIANTS: every byte of the caller's buffer comes from one answer, or none does. A refusal
//!   ends the exchange like an answer does: nobody waits for bytes that will not come.

/// Bytes one request may ask for (rngd's `MAX_ENTROPY_BYTES`).
pub const CHUNK: usize = 256;

const REQ_HEAD: [u8; 4] = *b"RG\x01\x01";
const RSP_HEAD: [u8; 4] = *b"RG\x01\x81";
/// `[R, G, ver, op|0x80, status, nonce:u32le]`, then the bytes.
const RSP_HEAD_LEN: usize = 9;
const STATUS_OK: u8 = 0;

/// The request for `len` bytes: `[R, G, ver, op, nonce:u32le, n:u16le]`. For a service that asks
/// from its loop; one that may wait calls `fill`.
#[must_use]
pub fn request(nonce: u32, len: u16) -> [u8; 10] {
    let mut req = [0u8; 10];
    req[..4].copy_from_slice(&REQ_HEAD);
    req[4..8].copy_from_slice(&nonce.to_le_bytes());
    req[8..].copy_from_slice(&len.to_le_bytes());
    req
}

/// What `frame` is to the request `nonce`: `None` = not its answer, `Some(false)` = a refusal or
/// not the bytes asked for, `Some(true)` = `out` is filled.
#[must_use]
pub fn answer(frame: &[u8], nonce: u32, out: &mut [u8]) -> Option<bool> {
    let (head, bytes) = frame.split_at_checked(RSP_HEAD_LEN)?;
    if head[..4] != RSP_HEAD || head[5..] != nonce.to_le_bytes() {
        return None;
    }
    let ok = head[4] == STATUS_OK && bytes.len() == out.len();
    if ok {
        out.copy_from_slice(bytes);
    }
    Some(ok)
}

/// Fills `out` (at most [`CHUNK`] bytes) from the entropy service at `rngd`. `other` is given every
/// frame of the reply inbox that is not this answer: an inbox shared with a call still in flight
/// loses nothing.
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
#[must_use]
pub fn fill(
    rngd: u32,
    reply: crate::SlotPair,
    out: &mut [u8],
    mut other: impl FnMut(&[u8]),
) -> bool {
    use core::sync::atomic::{AtomicU32, Ordering};
    use zeroize::Zeroize;

    static NONCE: AtomicU32 = AtomicU32::new(0x1000);
    if out.is_empty() || out.len() > CHUNK {
        return false;
    }
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let req = request(nonce, out.len() as u16);
    let mut buf = [0u8; RSP_HEAD_LEN + CHUNK];
    let filled = crate::exchange::call_matching(rngd, reply, &req, &mut buf, |frame| {
        let filled = answer(frame, nonce, out);
        if filled.is_none() {
            other(frame);
        }
        filled
    });
    buf.zeroize();
    filled.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(status: u8, nonce: u32, bytes: &[u8]) -> std::vec::Vec<u8> {
        let mut frame = std::vec::Vec::from(RSP_HEAD);
        frame.push(status);
        frame.extend_from_slice(&nonce.to_le_bytes());
        frame.extend_from_slice(bytes);
        frame
    }

    #[test]
    fn the_request_is_rngds() {
        assert_eq!(request(0x0403_0201, 24), *b"RG\x01\x01\x01\x02\x03\x04\x18\x00");
    }

    #[test]
    fn an_answer_fills_the_whole_buffer() {
        let mut out = [0u8; 4];
        assert_eq!(answer(&frame(0, 7, &[1, 2, 3, 4]), 7, &mut out), Some(true));
        assert_eq!(out, [1, 2, 3, 4]);
    }

    #[test]
    fn test_reject_a_refusal_or_a_short_answer_ends_the_wait_without_bytes() {
        let mut out = [9u8; 4];
        assert_eq!(answer(&frame(3, 7, &[]), 7, &mut out), Some(false));
        assert_eq!(answer(&frame(0, 7, &[1, 2, 3]), 7, &mut out), Some(false));
        assert_eq!(out, [9; 4], "nothing of it is used");
    }

    #[test]
    fn test_reject_an_answer_to_another_request() {
        let mut out = [0u8; 4];
        assert_eq!(answer(&frame(0, 8, &[1, 2, 3, 4]), 7, &mut out), None);
        assert_eq!(answer(b"SF\x01\x81\x00", 7, &mut out), None);
    }
}
