// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `bus/diag` (RFC-0128 §7, D2.25, `remote.bus.diag`): the RFC 863 discard pattern
//! that carries the transfer, recovery and backpressure proofs. The opener sends `count:u32le`
//! then `count` bytes of the pattern `i % 251`, then FIN; the sink verifies every byte as it
//! arrives (nothing is buffered) and answers `count:u32le, ok:u8` (ok = every byte matched AND
//! exactly `count` arrived). One definition for every end of a bus: dsoftbusd's gateway and its
//! local caller, and the desk-side lab peer (`nx lab peer`, TASK-0331 P1).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/diag.rs`
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

/// The pattern's period (a prime, so a shifted or repeated chunk never lines up).
const PERIOD: u32 = 251;
/// The answer's length.
pub const ANSWER_LEN: usize = 5;

/// The pattern byte at stream offset `i` (of the payload, after the 4-byte count).
#[must_use]
pub const fn pattern_byte(i: u32) -> u8 {
    (i % PERIOD) as u8
}

/// The receiving end of one diag stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sink {
    header: [u8; 4],
    header_len: u8,
    received: u32,
    ok: bool,
}

impl Default for Sink {
    fn default() -> Self {
        Self::new()
    }
}

impl Sink {
    /// A sink that has seen nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self { header: [0; 4], header_len: 0, received: 0, ok: true }
    }

    /// Verifies `bytes` (any split of the stream).
    pub fn feed(&mut self, mut bytes: &[u8]) {
        while self.header_len < 4 {
            let Some((&b, rest)) = bytes.split_first() else { return };
            self.header[self.header_len as usize] = b;
            self.header_len += 1;
            bytes = rest;
        }
        for &b in bytes {
            if b != pattern_byte(self.received) {
                self.ok = false;
            }
            self.received = self.received.saturating_add(1);
        }
    }

    /// The answer after the opener's FIN.
    #[must_use]
    pub fn answer(&self) -> [u8; ANSWER_LEN] {
        let expected = u32::from_le_bytes(self.header);
        let ok = self.ok && self.header_len == 4 && self.received == expected;
        let c = self.received.to_le_bytes();
        [c[0], c[1], c[2], c[3], u8::from(ok)]
    }
}

/// Decodes a sink's answer: `(count, ok)`.
#[must_use]
pub fn decode_answer(bytes: &[u8]) -> Option<(u32, bool)> {
    let [c0, c1, c2, c3, ok] = bytes else { return None };
    let ok = match ok {
        0 => false,
        1 => true,
        _ => return None,
    };
    Some((u32::from_le_bytes([*c0, *c1, *c2, *c3]), ok))
}
