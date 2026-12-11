// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Packet protection of the QUIC-v2 transport: the direction keys of a finished Noise XK
//! handshake (`nexus_noise_xk::PacketCipher`, explicit nonce = pn, associated data = the 12 B
//! header) plus the 64-pn replay window. `open` is the only door into authenticated plaintext:
//! window check (no state change) → AEAD open → mark the pn. A forged packet never moves the window.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; userspace/dsoftbus/core/tests/quic_v2_rejects.rs (replay, stale, tampered header)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use nexus_noise_xk::{PacketCipher, TransportKeys};

use super::packet::Header;
use super::{Reject, HEADER_LEN, MAX_DATAGRAM, MAX_PLAINTEXT, REPLAY_WINDOW};

/// Packet numbers accepted once: the largest seen plus a bitmap of the 63 below it.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReplayWindow {
    largest: Option<u32>,
    /// Bit `i` set ⇔ `largest - i` was accepted.
    seen: u64,
}

impl ReplayWindow {
    pub const fn new() -> Self {
        Self { largest: None, seen: 0 }
    }

    /// Refuses a pn accepted before or behind the window. Changes nothing.
    pub fn check(&self, pn: u32) -> Result<(), Reject> {
        let Some(largest) = self.largest else {
            return Ok(());
        };
        if pn > largest {
            return Ok(());
        }
        let back = largest - pn;
        if back >= REPLAY_WINDOW {
            return Err(Reject::StalePacketNumber);
        }
        if self.seen & (1u64 << back) != 0 {
            return Err(Reject::Replay);
        }
        Ok(())
    }

    /// Records `pn` as accepted. Called only after `check` passed and the packet opened.
    fn mark(&mut self, pn: u32) {
        match self.largest {
            None => {
                self.largest = Some(pn);
                self.seen = 1;
            }
            Some(largest) if pn > largest => {
                let shift = pn - largest;
                self.seen = if shift >= REPLAY_WINDOW { 0 } else { self.seen << shift };
                self.seen |= 1;
                self.largest = Some(pn);
            }
            Some(largest) => {
                let back = largest - pn;
                if back < REPLAY_WINDOW {
                    self.seen |= 1u64 << back;
                }
            }
        }
    }

    pub fn largest(&self) -> Option<u32> {
        self.largest
    }
}

/// Both direction keys of an established session and the receive direction's replay window.
pub struct PacketKeys {
    send: PacketCipher,
    recv: PacketCipher,
    window: ReplayWindow,
}

impl PacketKeys {
    pub fn new(keys: TransportKeys) -> Self {
        let (send, recv) = PacketCipher::pair(keys);
        Self { send, recv, window: ReplayWindow::new() }
    }

    /// Writes `header ‖ seal(pn, header, plaintext)` into `out`; returns the datagram length.
    pub fn seal(
        &self,
        header: &Header,
        plaintext: &[u8],
        out: &mut [u8; MAX_DATAGRAM],
    ) -> Result<usize, Reject> {
        if plaintext.len() > MAX_PLAINTEXT {
            return Err(Reject::PayloadTooLarge);
        }
        let raw = header.encode();
        out[..HEADER_LEN].copy_from_slice(&raw);
        let n = self
            .send
            .seal(u64::from(header.pn), &raw, plaintext, &mut out[HEADER_LEN..])
            .map_err(|_| Reject::PayloadTooLarge)?;
        Ok(HEADER_LEN + n)
    }

    /// Authenticates a PROTECTED packet: window check, AEAD open under nonce = pn with the raw
    /// header as associated data, then the pn is marked. Returns the plaintext.
    pub fn open<'o>(
        &mut self,
        header: &Header,
        raw_header: &[u8; HEADER_LEN],
        sealed: &[u8],
        out: &'o mut [u8; MAX_PLAINTEXT],
    ) -> Result<&'o [u8], Reject> {
        self.window.check(header.pn)?;
        let n = self
            .recv
            .open(u64::from(header.pn), raw_header, sealed, out)
            .map_err(|_| Reject::Aead)?;
        self.window.mark(header.pn);
        Ok(&out[..n])
    }

    pub fn window(&self) -> &ReplayWindow {
        &self.window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_accepts_once_and_refuses_stale() {
        let mut w = ReplayWindow::new();
        for pn in [5u32, 3, 70, 7] {
            assert_eq!(w.check(pn), Ok(()));
            w.mark(pn);
        }
        assert_eq!(w.check(70), Err(Reject::Replay));
        assert_eq!(w.check(7), Err(Reject::Replay));
        assert_eq!(w.check(6), Err(Reject::StalePacketNumber));
        assert_eq!(w.check(69), Ok(()));
        w.mark(1000);
        assert_eq!(w.check(70), Err(Reject::StalePacketNumber));
        assert_eq!(w.check(999), Ok(()));
    }
}
