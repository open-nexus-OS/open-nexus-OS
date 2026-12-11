// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The transmit side of a QUIC-v2 session (child of `session`): the handshake flight,
//! the CLOSE packet, and PROTECTED packets with ACK / DATA / PING. An ack-eliciting packet leaves
//! only when a full datagram fits the congestion window (PTO probes bypass it, RFC 9002 §7.5),
//! a tracking slot is free and the pacer holds a datagram's worth of tokens. Retransmissions go
//! before new data; a packet number is never reused (retransmitted data gets a new pn).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/quic_v2_recovery.rs (sizes, burst, recovery)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::super::packet::{
    encode_ack, encode_close, encode_data, encode_handshake, encode_ping, DATA_FRAME_OVERHEAD,
    MAX_DATA_PAYLOAD,
};
use super::super::recovery::SentPacket;
use super::super::stream::Range;
use super::super::{MAX_DATAGRAM, MAX_PLAINTEXT, PN_LAST};
use super::{close_code, CloseReason, Header, PacketType, Session};

const MDS: u64 = MAX_DATAGRAM as u64;

impl Session {
    pub(super) fn transmit_open(
        &mut self,
        now: u64,
        out: &mut [u8; MAX_DATAGRAM],
    ) -> Option<usize> {
        if let Some((kind, payload)) = self.hs.pending_flight() {
            let hdr = Header { kind, dcid: self.cid, pn: 0 };
            let n = encode_handshake(&hdr, payload, out).ok()?;
            let count = self.hs.on_flight_sent(now);
            out[8..12].copy_from_slice(&count.to_be_bytes());
            self.stats.packets_sent += 1;
            self.stats.bytes_sent += n as u64;
            return Some(n);
        }
        if !self.is_established() {
            return None;
        }
        // pn PN_LAST is reserved for the CLOSE that ends the space.
        if self.next_pn >= u64::from(PN_LAST) {
            self.begin_close(close_code::PN_EXHAUSTED, CloseReason::PnExhausted);
            return self.poll_transmit(now, out);
        }
        if self.send.is_exhausted() {
            self.begin_close(close_code::STREAM_EXHAUSTED, CloseReason::StreamExhausted);
            return self.poll_transmit(now, out);
        }
        self.build_protected(now, out)
    }

    pub(super) fn build_close(&mut self, code: u8, out: &mut [u8; MAX_DATAGRAM]) -> Option<usize> {
        let keys = self.keys.as_ref()?;
        let mut plain = [0u8; 2];
        let len = encode_close(code, &mut plain).ok()?;
        let pn = u32::try_from(self.next_pn).unwrap_or(PN_LAST);
        let hdr = Header { kind: PacketType::Protected, dcid: self.cid, pn };
        let n = keys.seal(&hdr, &plain[..len], out).ok()?;
        self.next_pn = self.next_pn.saturating_add(1);
        self.stats.packets_sent += 1;
        self.stats.bytes_sent += n as u64;
        Some(n)
    }

    /// Wants to send an ack-eliciting packet that only the pacer holds back.
    fn wants_eliciting(&self) -> bool {
        self.probes > 0 || self.ping_pending || self.send.has_pending()
    }

    fn window_allows(&self) -> bool {
        self.probes > 0 || self.recovery.cc().available() >= MDS
    }

    pub(super) fn pacing_deadline(&self) -> Option<u64> {
        if !self.wants_eliciting() || !self.window_allows() {
            return None;
        }
        if !self.recovery.can_track() && self.probes == 0 {
            return None;
        }
        if self.pacer.tokens() >= MDS {
            return None;
        }
        let cc = self.recovery.cc();
        Some(self.pacer.next_send_time(cc.cwnd(), self.recovery.rtt().smoothed()))
    }

    /// The next stream range for a packet with `room` payload bytes.
    fn next_chunk(&mut self, room: usize) -> Option<(Range, bool)> {
        if let Some(r) = self.send.take_retx(room) {
            return Some((r, true));
        }
        if let Some(r) = self.send.take_new(room) {
            return Some((r, false));
        }
        if self.probes > 0 && !self.probe_cloned {
            // RFC 9002 §6.2.4: a probe re-sends data in flight when there is nothing new.
            let r = self.recovery.oldest_in_flight_data()?;
            self.probe_cloned = true;
            let len = usize::from(r.len).min(room) as u16;
            return Some((Range { off: r.off, len }, true));
        }
        None
    }

    fn build_protected(&mut self, now: u64, out: &mut [u8; MAX_DATAGRAM]) -> Option<usize> {
        let probe = self.probes > 0;
        let cwnd = self.recovery.cc().cwnd();
        let srtt = self.recovery.rtt().smoothed();
        let may_elicit =
            self.wants_eliciting() && self.window_allows() && self.pacer.can_send(now, cwnd, srtt);
        let ack_due = self.ack.is_due(now);
        if !may_elicit && !ack_due {
            return None;
        }
        let mut plain = [0u8; MAX_PLAINTEXT];
        let mut len = 0;
        if ack_due || (may_elicit && self.ack.has_unacked()) {
            if let Some(f) = self.ack.frame(now) {
                if let Ok(n) = encode_ack(&f, &mut plain) {
                    len += n;
                    self.ack.on_ack_sent();
                }
            }
        }
        let mut tracked = false;
        let mut untracked_ping = false;
        let mut data = None;
        let mut retx = false;
        if may_elicit && self.recovery.can_track() {
            let room = (MAX_PLAINTEXT - len - DATA_FRAME_OVERHEAD).min(MAX_DATA_PAYLOAD);
            if let Some((r, is_retx)) = self.next_chunk(room) {
                let mut bytes = [0u8; MAX_DATA_PAYLOAD];
                let n = usize::from(r.len);
                self.send.copy_out(r, &mut bytes);
                let encoded = u32::try_from(r.off).map_err(|_| ()).and_then(|off| {
                    encode_data(off, &bytes[..n], &mut plain[len..]).map_err(|_| ())
                });
                let Ok(w) = encoded else {
                    // Excluded by the room and offset bounds; close rather than drop the range.
                    self.begin_close(close_code::INTERNAL, CloseReason::Internal);
                    return None;
                };
                len += w;
                tracked = true;
                data = Some(r);
                retx = is_retx;
            }
            if !tracked && (probe || self.ping_pending) {
                len += encode_ping(&mut plain[len..]).ok()?;
                tracked = true;
            }
        } else if may_elicit && probe {
            // Tracking is full: an untracked PING still elicits the ACK that resolves the ring.
            len += encode_ping(&mut plain[len..]).ok()?;
            untracked_ping = true;
        }
        if len == 0 {
            return None;
        }
        let pn = u32::try_from(self.next_pn).ok()?;
        let hdr = Header { kind: PacketType::Protected, dcid: self.cid, pn };
        let keys = self.keys.as_ref()?;
        let Ok(n) = keys.seal(&hdr, &plain[..len], out) else {
            self.begin_close(close_code::INTERNAL, CloseReason::Internal);
            return None;
        };
        self.next_pn += 1;
        self.recovery.note_sent_pn(pn);
        if tracked {
            let app_limited = !self.send.has_pending();
            let size = u16::try_from(n).unwrap_or(u16::MAX);
            self.recovery.on_sent(SentPacket { pn, time_sent: now, size, data, app_limited });
        }
        if tracked || untracked_ping {
            self.probes = self.probes.saturating_sub(1);
            self.ping_pending = false;
            self.pacer.on_sent(n as u64);
            if !self.sent_eliciting_since_recv {
                self.idle_base = now;
                self.sent_eliciting_since_recv = true;
            }
        }
        self.stats.packets_sent += 1;
        self.stats.bytes_sent += n as u64;
        if retx {
            self.stats.retransmits += 1;
        }
        Some(n)
    }
}
