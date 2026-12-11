// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: One QUIC-v2 session, sans-IO (RFC-0128 §3–§4). The caller feeds `on_datagram(now, …)`
//! and `on_deadline(now)`, drains `poll_transmit(now, …)` until `None`, then sleeps until
//! `next_deadline()`. Receive order is the authentication invariant: size → header → cid → key →
//! replay window → AEAD open → frame validation → apply. Only the apply step reaches the stream.
//! Liveness is the transport's: handshake give-up 10 s, idle close 30 s, no keepalive.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/quic_v2_recovery.rs, userspace/dsoftbus/core/tests/quic_v2_rejects.rs, unit tests below
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

#[path = "session_tx.rs"]
mod tx;

use super::ack::AckTracker;
use super::crypto::PacketKeys;
use super::handshake::{Handshake, Identity, Keys, Msg3Outcome, Role};
use super::pacing::Pacer;
use super::packet::{Frame, FrameReader, Header, PacketType};
use super::recovery::{Recovery, TimerAction};
use super::stream::{RecvStream, SendStream};
use super::{Reject, HEADER_LEN, IDLE_TIMEOUT_NS, MAX_ACK_DELAY_NS, MAX_DATAGRAM, MAX_PLAINTEXT};

/// The connection id of a session: chosen by the initiator, carried as `dcid` in both
/// directions, the demultiplexing key of the one session socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnectionId(pub u32);

/// Codes of the CLOSE frame.
pub mod close_code {
    pub const NO_ERROR: u8 = 0;
    pub const PROTOCOL_VIOLATION: u8 = 1;
    pub const PN_EXHAUSTED: u8 = 2;
    pub const STREAM_EXHAUSTED: u8 = 3;
    pub const INTERNAL: u8 = 4;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// `close()` was called.
    Local,
    /// The peer sent CLOSE with this code.
    Peer(u8),
    /// No confirmed handshake 10 s after the first MSG1.
    HandshakeTimeout,
    /// A Noise message did not verify.
    HandshakeFailed,
    /// No authenticated packet for the idle timeout.
    IdleTimeout,
    /// An authenticated packet broke the protocol (malformed frame, ACK of an unsent pn).
    ProtocolViolation,
    /// The next packet number would exceed 2^32 − 1.
    PnExhausted,
    /// The 4 GiB stream offset space is used up and acknowledged.
    StreamExhausted,
    /// A bound that the design excludes was hit; closing instead of losing data.
    Internal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Handshaking,
    Established,
    Closed(CloseReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Open,
    /// CLOSE goes out with the next `poll_transmit`, then `Closed`.
    Closing {
        code: u8,
        reason: CloseReason,
    },
    Closed(CloseReason),
}

/// Counters and the live recovery state of one session (ids, counts and times only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub packets_sent: u64,
    pub bytes_sent: u64,
    pub packets_received: u64,
    /// Packets that carried retransmitted stream data (lost ranges and PTO probe copies).
    pub retransmits: u64,
    /// Packets declared lost.
    pub lost: u64,
    /// PTO expiries.
    pub pto: u64,
    /// `write` calls that were not accepted in full (backpressure).
    pub send_full: u64,
    /// Datagrams refused by `on_datagram`.
    pub rejected: u64,
    pub reorder_dropped: u64,
    pub window_dropped: u64,
    pub congestion_events: u64,
    pub persistent_congestion: u64,
    pub srtt_ns: u64,
    pub rttvar_ns: u64,
    pub min_rtt_ns: u64,
    pub cwnd: u64,
    pub bytes_in_flight: u64,
}

pub struct Session {
    cid: ConnectionId,
    hs: Handshake,
    keys: Option<PacketKeys>,
    phase: Phase,
    recovery: Recovery,
    pacer: Pacer,
    ack: AckTracker,
    send: SendStream,
    recv: RecvStream,
    /// The next pn of this endpoint's protected packet space.
    next_pn: u64,
    /// PTO probes still to send.
    probes: u8,
    /// This PTO's probes already re-sent the oldest in-flight data.
    probe_cloned: bool,
    /// An ack-eliciting packet is owed (the responder's confirmation of the handshake).
    ping_pending: bool,
    idle_base: u64,
    sent_eliciting_since_recv: bool,
    stats: Stats,
}

impl Session {
    /// Initiator: MSG1 leaves with the first `poll_transmit`, which starts the give-up clock.
    pub fn connect(cid: ConnectionId, id: &Identity) -> Self {
        Self::new(cid, Handshake::initiator(id))
    }

    /// Responder: waits for MSG1 (the caller creates it for an admitted peer's first MSG1).
    pub fn accept(cid: ConnectionId, id: &Identity) -> Self {
        Self::new(cid, Handshake::responder(id))
    }

    fn new(cid: ConnectionId, hs: Handshake) -> Self {
        Self {
            cid,
            hs,
            keys: None,
            phase: Phase::Open,
            recovery: Recovery::new(),
            pacer: Pacer::new(),
            ack: AckTracker::new(),
            send: SendStream::new(),
            recv: RecvStream::new(),
            next_pn: 0,
            probes: 0,
            probe_cloned: false,
            ping_pending: false,
            idle_base: 0,
            sent_eliciting_since_recv: false,
            stats: Stats::default(),
        }
    }

    pub fn cid(&self) -> ConnectionId {
        self.cid
    }

    pub fn role(&self) -> Role {
        self.hs.role()
    }

    pub fn state(&self) -> SessionState {
        match self.phase {
            Phase::Open if self.is_established() => SessionState::Established,
            Phase::Open => SessionState::Handshaking,
            Phase::Closing { reason, .. } | Phase::Closed(reason) => SessionState::Closed(reason),
        }
    }

    /// Keys exist, the handshake is confirmed, the session is open.
    pub fn is_established(&self) -> bool {
        self.phase == Phase::Open && self.keys.is_some() && self.hs.is_confirmed()
    }

    pub fn is_closed(&self) -> bool {
        !matches!(self.phase, Phase::Open)
    }

    /// Queues stream bytes; returns how many were accepted (fewer = backpressure).
    pub fn write(&mut self, bytes: &[u8]) -> usize {
        if self.phase != Phase::Open {
            return 0;
        }
        let n = self.send.write(bytes);
        if n < bytes.len() {
            self.stats.send_full += 1;
        }
        n
    }

    /// Room in the send buffer (the mux's credit source).
    pub fn send_room(&self) -> usize {
        if self.phase == Phase::Open {
            self.send.room()
        } else {
            0
        }
    }

    /// Reads in-order stream bytes (also after close, until the buffer is empty).
    pub fn read(&mut self, out: &mut [u8]) -> usize {
        self.recv.read(out)
    }

    pub fn readable(&self) -> usize {
        self.recv.readable()
    }

    /// Closes the session: CLOSE(NO_ERROR) leaves with the next `poll_transmit`.
    pub fn close(&mut self) {
        self.begin_close(close_code::NO_ERROR, CloseReason::Local);
    }

    pub fn stats(&self) -> Stats {
        let mut s = self.stats;
        let rtt = self.recovery.rtt();
        let cc = self.recovery.cc();
        s.lost = self.recovery.lost_total();
        s.pto = self.recovery.pto_total();
        s.congestion_events = cc.congestion_events();
        s.persistent_congestion = cc.persistent_congestion_events();
        s.srtt_ns = rtt.smoothed();
        s.rttvar_ns = rtt.rttvar();
        s.min_rtt_ns = rtt.min();
        s.cwnd = cc.cwnd();
        s.bytes_in_flight = cc.bytes_in_flight();
        s
    }

    fn max_ack_delay(&self) -> u64 {
        if self.hs.is_confirmed() {
            MAX_ACK_DELAY_NS
        } else {
            0
        }
    }

    fn idle_deadline(&self) -> u64 {
        let pto3 = self.recovery.rtt().pto_base(self.max_ack_delay()).saturating_mul(3);
        self.idle_base.saturating_add(IDLE_TIMEOUT_NS.max(pto3))
    }

    fn begin_close(&mut self, code: u8, reason: CloseReason) {
        if self.phase != Phase::Open {
            return;
        }
        if self.keys.is_some() {
            self.phase = Phase::Closing { code, reason };
        } else {
            self.finish(reason);
        }
    }

    fn finish(&mut self, reason: CloseReason) {
        self.phase = Phase::Closed(reason);
        self.keys = None;
        self.hs.abandon();
        self.probes = 0;
        self.ping_pending = false;
    }

    fn violation(&mut self, e: Reject) -> Reject {
        self.begin_close(close_code::PROTOCOL_VIOLATION, CloseReason::ProtocolViolation);
        e
    }

    /// Feeds one received datagram. `Err` names why it was refused; refusals of unauthenticated
    /// input leave the session unchanged.
    pub fn on_datagram(&mut self, now: u64, datagram: &[u8]) -> Result<(), Reject> {
        let r = self.receive(now, datagram);
        match r {
            Ok(()) => self.stats.packets_received += 1,
            Err(e) => {
                self.stats.rejected += 1;
                match e {
                    Reject::ReorderFull => self.stats.reorder_dropped += 1,
                    Reject::DataBeyondWindow => self.stats.window_dropped += 1,
                    _ => {}
                }
            }
        }
        r
    }

    fn receive(&mut self, now: u64, datagram: &[u8]) -> Result<(), Reject> {
        if self.phase != Phase::Open {
            return Err(Reject::Closed);
        }
        let (hdr, raw, body) = Header::parse(datagram)?;
        if hdr.dcid != self.cid {
            return Err(Reject::WrongConnection);
        }
        match hdr.kind {
            PacketType::Protected => self.on_protected(now, &hdr, &raw, body),
            PacketType::Msg1 => {
                let r = self.hs.on_msg1(now, body);
                self.on_handshake_result(r)
            }
            PacketType::Msg2 => match self.hs.on_msg2(now, body) {
                Ok(keys) => {
                    self.install(now, keys);
                    Ok(())
                }
                Err(e) => self.on_handshake_result(Err(e)),
            },
            PacketType::Msg3 => match self.hs.on_msg3(now, body) {
                Ok(Msg3Outcome::Established(keys)) => {
                    self.install(now, keys);
                    self.idle_base = now;
                    self.ping_pending = true;
                    Ok(())
                }
                Ok(Msg3Outcome::Duplicate) => {
                    self.ping_pending = true;
                    Ok(())
                }
                Err(e) => self.on_handshake_result(Err(e)),
            },
        }
    }

    fn on_handshake_result(&mut self, r: Result<(), Reject>) -> Result<(), Reject> {
        if r == Err(Reject::HandshakeFailed) {
            self.finish(CloseReason::HandshakeFailed);
        }
        r
    }

    fn install(&mut self, now: u64, keys: Keys) {
        self.keys = Some(PacketKeys::new(keys.keys));
        if let Some(sample) = keys.rtt_sample {
            self.recovery.on_handshake_rtt(sample, now);
        }
    }

    fn on_protected(
        &mut self,
        now: u64,
        hdr: &Header,
        raw: &[u8; HEADER_LEN],
        body: &[u8],
    ) -> Result<(), Reject> {
        let Some(keys) = self.keys.as_mut() else {
            return Err(Reject::Unauthenticated);
        };
        let mut plain = [0u8; MAX_PLAINTEXT];
        let pt = keys.open(hdr, raw, body, &mut plain)?;
        // Authenticated. Validate every frame before any is applied.
        for f in FrameReader::new(pt) {
            match f {
                Err(e) => return Err(self.violation(e)),
                Ok(Frame::Ack(a)) => {
                    if let Err(e) = self.recovery.validate_ack(&a) {
                        return Err(self.violation(e));
                    }
                }
                Ok(_) => {}
            }
        }
        self.idle_base = now;
        self.sent_eliciting_since_recv = false;
        self.hs.confirm();
        let max_ack_delay = self.max_ack_delay();
        let mut eliciting = false;
        let mut dropped = None;
        for f in FrameReader::new(pt).flatten() {
            match f {
                Frame::Ack(a) => {
                    if self.recovery.on_ack(&a, now, max_ack_delay, &mut self.send).is_err() {
                        self.begin_close(close_code::INTERNAL, CloseReason::Internal);
                        return Ok(());
                    }
                }
                Frame::Data { off, bytes } => {
                    eliciting = true;
                    if let Err(e) = self.recv.on_data(off, bytes) {
                        dropped = Some(e);
                    }
                }
                Frame::Ping => eliciting = true,
                Frame::Close { code } => {
                    self.finish(CloseReason::Peer(code));
                    return Ok(());
                }
            }
        }
        match dropped {
            // Committed: acknowledge. A dropped DATA leaves the packet unacknowledged.
            None => {
                self.ack.on_packet(hdr.pn, eliciting, now);
                Ok(())
            }
            Some(e) => Err(e),
        }
    }

    /// Fires every timer that is due at `now`. Call `poll_transmit` afterwards.
    pub fn on_deadline(&mut self, now: u64) {
        if self.phase != Phase::Open {
            return;
        }
        if self.hs.give_up_deadline().is_some_and(|t| now >= t) {
            self.finish(CloseReason::HandshakeTimeout);
            return;
        }
        if self.is_established() && now >= self.idle_deadline() {
            self.finish(CloseReason::IdleTimeout);
            return;
        }
        self.hs.on_deadline(now, self.recovery.rtt().pto_base(0));
        if self.is_established() && self.probes == 0 {
            let max_ack_delay = self.max_ack_delay();
            match self.recovery.on_deadline(now, max_ack_delay, &mut self.send) {
                Ok(TimerAction::Probe) => {
                    self.probes = 2;
                    self.probe_cloned = false;
                }
                Ok(TimerAction::None) => {}
                Err(_) => self.begin_close(close_code::INTERNAL, CloseReason::Internal),
            }
        }
    }

    /// The earliest time `on_deadline` has work, if any.
    pub fn next_deadline(&self) -> Option<u64> {
        if self.phase != Phase::Open {
            return None;
        }
        let mut d: Option<u64> = None;
        let mut add = |t: Option<u64>| {
            if let Some(t) = t {
                d = Some(d.map_or(t, |c| c.min(t)));
            }
        };
        add(self.hs.give_up_deadline());
        add(self.hs.retransmit_deadline(self.recovery.rtt().pto_base(0)));
        if self.is_established() {
            add(Some(self.idle_deadline()));
            if self.probes == 0 {
                add(self.recovery.deadline(self.max_ack_delay()));
            }
            add(self.ack.deadline());
            add(self.pacing_deadline());
        }
        d
    }

    /// Drains one datagram to send, if any. Every datagram is at most `MAX_DATAGRAM` bytes.
    pub fn poll_transmit(&mut self, now: u64, out: &mut [u8; MAX_DATAGRAM]) -> Option<usize> {
        match self.phase {
            Phase::Closed(_) => None,
            Phase::Closing { code, reason } => {
                let n = self.build_close(code, out);
                self.finish(reason);
                n
            }
            Phase::Open => self.transmit_open(now, out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::PN_LAST;
    use nexus_noise_xk::TransportKeys;

    fn established_pair() -> (Session, Session) {
        let ka = TransportKeys { send: [1; 32], recv: [2; 32] };
        let kb = TransportKeys { send: [2; 32], recv: [1; 32] };
        let id = Identity {
            local: nexus_noise_xk::StaticKeypair::from_secret([3; 32]),
            remote_static: [0; 32],
            eph_seed: [4; 32],
        };
        let mut a = Session::accept(ConnectionId(1), &id);
        let mut b = Session::accept(ConnectionId(1), &id);
        a.keys = Some(PacketKeys::new(ka));
        b.keys = Some(PacketKeys::new(kb));
        a.hs.force_done();
        b.hs.force_done();
        (a, b)
    }

    #[test]
    fn pn_exhaustion_closes_before_the_space_wraps() {
        let (mut a, mut b) = established_pair();
        a.next_pn = u64::from(PN_LAST) - 1;
        a.write(b"x");
        let mut out = [0u8; MAX_DATAGRAM];
        let n = a.poll_transmit(0, &mut out).unwrap();
        assert_eq!(b.on_datagram(0, &out[..n]), Ok(()));
        // pn = PN_LAST is reserved for the CLOSE that ends the space.
        a.write(b"y");
        let n = a.poll_transmit(1, &mut out).unwrap();
        assert_eq!(a.state(), SessionState::Closed(CloseReason::PnExhausted));
        assert_eq!(&out[8..12], &PN_LAST.to_be_bytes());
        assert_eq!(b.on_datagram(1, &out[..n]), Ok(()));
        assert_eq!(b.state(), SessionState::Closed(CloseReason::Peer(close_code::PN_EXHAUSTED)));
        assert!(a.poll_transmit(2, &mut out).is_none());
    }
}
