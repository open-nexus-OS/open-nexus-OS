// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer` — the desk-side bus node (TASK-0331 P1, RFC-0128): `dsoftbus-core`
//! (discovery, the QUIC-v2 session, the mux) over this host's UDP sockets, the second device of
//! the real-link proof. It admits exactly ONE id — the pin — and only from the lab range; every
//! other announce is refused and counted. Roles come from the ids as on a device: the lower id
//! dials the endpoint of the other's admitted announce, the higher id accepts a MSG1 only from
//! such an endpoint. On hearing the pinned device the node announces first and dials a moment
//! later, so its MSG1 never arrives before the announce that admits it. The loop sleeps until a
//! datagram or the earliest deadline of discovery, the session, the call in flight or the
//! stranger; it ends when the plan's rungs are done or the window closes.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (two nodes over loopback sockets, both dial directions, refusals)

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use dsoftbus_core::discovery::{
    Admission, Admit, AnnounceOutcome, DeviceId, Discovery, Ipv4, Msg1Verdict, PeerAddr,
};
use dsoftbus_core::mux_v2::MuxHostEndpoint;
use dsoftbus_core::transport::{
    CloseReason, ConnectionId, Header, Identity, PacketType, Session, SessionState, MS,
};
use nexus_noise_xk::StaticKeypair;
use sha2::{Digest, Sha256};

use super::io::{Cidr, Datagram, Io, LinkKind, Source};
use super::ladder::{Ladder, StrangerRun};
use super::link::Link;
use super::summary::{Plan, Summary, BULK_BYTES};

/// Between this node's announce and its dial: the device admits the announce first.
const DIAL_GAP_NS: u64 = 300 * MS;
/// An admitted announce is answered with this node's own at most this often.
const REPLY_GAP_NS: u64 = 1_000 * MS;
/// Frames still owed are flushed in at most this many rounds per pass.
const FLUSH_ROUNDS: usize = 4;

/// The randomness of one run (drawn once by the caller; the host tests pass fixed bytes).
pub(crate) struct Seeds {
    /// This run's trace id and edge span (R7).
    pub(crate) trace: u64,
    pub(crate) span: u64,
    /// The stranger's static secret and its handshake's ephemeral seed (never stored).
    pub(crate) stranger: [u8; 32],
    pub(crate) stranger_eph: [u8; 32],
    /// The base of this node's per-handshake ephemeral seeds.
    pub(crate) eph: [u8; 32],
}

/// The admission authority of the desk side: the pin, from the lab range.
struct Pin {
    id: DeviceId,
    range: Cidr,
}

impl Admission for Pin {
    fn decide(&mut self, id: &DeviceId, from: Ipv4) -> Admit {
        if *id == self.id && self.range.contains(Ipv4Addr::from(from)) {
            Admit::Allow
        } else {
            Admit::Deny
        }
    }
}

/// The desk-side node.
pub(crate) struct Node {
    io: Io,
    keys: StaticKeypair,
    id: DeviceId,
    pin: Pin,
    disc: Discovery,
    link: Option<Link>,
    ladder: Ladder,
    stranger: StrangerRun,
    plan: Plan,
    sum: Summary,
    start: Instant,
    dial_at: Option<u64>,
    replied_at: Option<u64>,
    eph: [u8; 32],
    handshakes: u64,
    next_cid: u32,
    note: fn(&str),
}

fn endpoint(addr: PeerAddr) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::from(addr.ip), addr.port)
}

impl Node {
    /// A node with the static `secret` that admits only `pin` from `range`. `note` receives the
    /// run's progress lines (counts only).
    pub(crate) fn new(
        io: Io,
        secret: [u8; 32],
        pin: DeviceId,
        range: Cidr,
        plan: Plan,
        seeds: Seeds,
        note: fn(&str),
    ) -> Self {
        let keys = StaticKeypair::from_secret(secret);
        let id = DeviceId::from_static_key(&keys.public);
        let mut sum = Summary { peer_id: id.as_str().to_string(), ..Summary::default() };
        let stranger = StrangerRun::new(seeds.stranger, seeds.stranger_eph, &mut sum.stranger);
        let seed = u32::from_le_bytes([id.as_bytes()[0], id.as_bytes()[1], id.as_bytes()[2], 0]);
        Self {
            io,
            keys,
            id,
            pin: Pin { id: pin, range },
            disc: Discovery::new(id, 0),
            link: None,
            ladder: Ladder::new(&plan, seeds.trace, seeds.span),
            stranger,
            plan,
            sum,
            start: Instant::now(),
            dial_at: None,
            replied_at: None,
            eph: seeds.eph,
            handshakes: 0,
            next_cid: seed | 1,
            note,
        }
    }

    fn now(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// The identity of one handshake: an ephemeral seed no other handshake of this run uses.
    fn handshake(&mut self, remote: [u8; 32]) -> Identity {
        self.handshakes += 1;
        let mut h = Sha256::new();
        h.update(b"nx lab peer eph v1");
        h.update(self.eph);
        h.update(remote);
        h.update(self.handshakes.to_le_bytes());
        Identity { local: self.keys, remote_static: remote, eph_seed: h.finalize().into() }
    }

    /// Runs until the plan is done or `window` closed, then closes the session and judges.
    pub(crate) fn run(mut self, window: Duration) -> Summary {
        let end = u64::try_from(window.as_nanos()).unwrap_or(u64::MAX);
        loop {
            let now = self.now();
            self.pump(now);
            if now >= end || self.finished() {
                break;
            }
            let wake = self.next_deadline().map_or(end, |at| at.min(end));
            let first = self.io.rx.recv_timeout(Duration::from_nanos(wake.saturating_sub(now)));
            match first {
                Ok(d) => self.on_datagram(d),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(d) = self.io.rx.try_recv() {
                self.on_datagram(d);
            }
        }
        let now = self.now();
        if let Some(link) = self.link.as_mut() {
            // CLOSE leaves with this transmit; the other end frees its slot at once.
            link.session.close();
            link.transmit(&self.io, now);
        }
        self.sum.refused_unpinned =
            u32::try_from(self.disc.stats().refused_acl).unwrap_or(u32::MAX);
        self.sum.link = match self.io.link {
            LinkKind::Lan => "lan",
            #[cfg(test)]
            LinkKind::Loopback => "loopback",
        }
        .to_string();
        self.sum.host_to_board = match (self.sum.established > 0, self.io.announces_to_group()) {
            (false, _) => "none",
            (true, true) => "group",
            (true, false) => "unicast",
        }
        .to_string();
        self.sum.judge(&self.plan);
        self.sum
    }

    fn served_ok(&self) -> bool {
        !self.plan.expect_served
            || (self.sum.served.diag_ok && self.sum.served.diag_bytes == BULK_BYTES)
    }

    fn finished(&self) -> bool {
        !self.plan.stay
            && self.ladder.done()
            && self.served_ok()
            && (!self.plan.stranger || self.stranger.done())
    }

    fn next_deadline(&self) -> Option<u64> {
        let d = self.disc.next_deadline();
        [
            Some(d.announce),
            d.discovery,
            self.dial_at,
            self.link.as_ref().and_then(|l| l.session.next_deadline()),
            self.link.as_ref().filter(|l| l.is_up()).and_then(|_| self.ladder.next_deadline()),
            self.stranger.next_deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn on_datagram(&mut self, d: Datagram) {
        let now = self.now();
        match d.source {
            Source::Discovery => self.on_announce(now, d.from, &d.bytes),
            Source::Session => self.on_session(now, d.from, &d.bytes),
            Source::Stranger => self.stranger.on_answer(&mut self.sum.stranger),
        }
    }

    fn live(&self) -> bool {
        self.link.as_ref().is_some_and(|l| !l.session.is_closed())
    }

    fn announce(&self) {
        if let Ok(packet) = self.disc.announce_packet(self.io.port, &self.keys.public, &[]) {
            self.io.send_announce(&packet);
        }
    }

    /// One datagram of the discovery socket: only the pin from the lab range is admitted.
    fn on_announce(&mut self, now: u64, from: SocketAddrV4, bytes: &[u8]) {
        let outcome = self.disc.on_announce(now, from.ip().octets(), bytes, &mut self.pin);
        if !matches!(outcome, AnnounceOutcome::Admitted { .. }) {
            return;
        }
        self.sum.board_announces_heard = self.sum.board_announces_heard.saturating_add(1);
        if self.sum.board_announces_heard == 1 {
            (self.note)("lab peer: the pinned device announced");
        }
        if self.link.as_ref().is_some_and(Link::is_up) {
            return;
        }
        // No session yet: it learns of this node before a MSG1 of this node can reach it — and
        // again while a handshake is still unanswered (the first answer may have been lost).
        if self.replied_at.is_none_or(|at| now >= at.saturating_add(REPLY_GAP_NS)) {
            self.replied_at = Some(now);
            self.announce();
        }
        if !self.live() && self.disc.initiates_to(&self.pin.id) && self.dial_at.is_none() {
            self.dial_at = Some(now.saturating_add(DIAL_GAP_NS));
        }
    }

    /// Dials the pin if this node initiates to it and no session is live or backing off.
    fn dial(&mut self, now: u64) {
        let pin = self.pin.id;
        if self.live() || !self.disc.initiates_to(&pin) {
            return;
        }
        let (Some(target), Some(peer)) =
            (self.disc.dial_target(&pin, now), self.disc.peer(&pin, now).copied())
        else {
            return;
        };
        self.ladder.on_down();
        let ident = self.handshake(peer.key);
        let cid = ConnectionId(self.next_cid);
        self.next_cid = self.next_cid.wrapping_add(2).max(1);
        let session = Session::connect(cid, &ident);
        self.link = Some(Link::new(peer.id, peer.key, endpoint(target), true, session, now));
    }

    /// One datagram of the session socket.
    fn on_session(&mut self, now: u64, from: SocketAddrV4, bytes: &[u8]) {
        let Ok((hdr, _, _)) = Header::parse(bytes) else { return };
        if let Some(link) = self.link.as_mut() {
            if link.session.cid() == hdr.dcid && link.addr.ip() == from.ip() {
                // A refused datagram changes nothing and is counted in the session's stats.
                let _ = link.session.on_datagram(now, bytes);
                return;
            }
        }
        if hdr.kind == PacketType::Msg1 {
            self.accept(now, from, hdr, bytes);
        }
    }

    /// A MSG1 no session owns: only from the admitted peer's announced endpoint, only if this
    /// node is the pair's responder, never over a live established session.
    fn accept(&mut self, now: u64, from: SocketAddrV4, hdr: Header, bytes: &[u8]) {
        let verdict = self.disc.on_msg1(now, from.ip().octets());
        let at = PeerAddr { ip: from.ip().octets(), port: from.port() };
        let peer = self
            .disc
            .peers(now)
            .find(|p| p.addr == at || p.candidate == Some(at))
            .copied()
            .filter(|p| !self.disc.initiates_to(&p.id));
        let peer = match (verdict, peer) {
            (Msg1Verdict::Accept, Some(peer)) => peer,
            (Msg1Verdict::RateLimited, _) => return,
            _ => {
                self.sum.msg1_refused = self.sum.msg1_refused.saturating_add(1);
                return;
            }
        };
        if self.link.as_ref().is_some_and(Link::is_up) {
            return;
        }
        self.ladder.on_down();
        let ident = self.handshake(peer.key);
        let mut link =
            Link::new(peer.id, peer.key, from, false, Session::accept(hdr.dcid, &ident), now);
        let _ = link.session.on_datagram(now, bytes);
        self.link = Some(link);
    }

    /// Everything due at `now`: discovery, the dial, the session, its streams and rungs, the
    /// stranger.
    fn pump(&mut self, now: u64) {
        let d = self.disc.next_deadline();
        if d.announce <= now || d.discovery.is_some_and(|at| at <= now) {
            let events = self.disc.on_deadline(now);
            if events.announce_due {
                self.announce();
            }
            if events.expired.contains(&self.pin.id) {
                if let Some(link) = self.link.as_mut() {
                    link.session.close();
                }
            }
            if events.dial_ready.contains(&self.pin.id) {
                self.dial(now);
            }
        }
        if self.dial_at.is_some_and(|at| at <= now) {
            self.dial_at = None;
            self.dial(now);
        }
        if let Some(link) = self.link.as_mut() {
            if link.session.next_deadline().is_some_and(|at| at <= now) {
                link.session.on_deadline(now);
            }
        }
        self.settle(now);
        if let Some(link) = self.link.as_mut().filter(|l| l.is_up()) {
            link.ingest();
            link.accept(&mut self.sum.served);
            if link.serve(&mut self.sum.served) {
                (self.note)("lab peer: a diag stream of the device was served");
            }
            self.ladder.progress(link, &self.id, now, &mut self.sum.asked);
            for _ in 0..FLUSH_ROUNDS {
                link.flush();
                link.transmit(&self.io, now);
                if !link.has_backlog() {
                    break;
                }
            }
        } else if let Some(link) = self.link.as_mut() {
            link.transmit(&self.io, now);
        }
        self.settle(now);
        self.run_stranger(now);
    }

    /// The stranger starts once this node's rungs are done and the device's bulk was served.
    fn run_stranger(&mut self, now: u64) {
        if !self.plan.stranger {
            return;
        }
        if !self.stranger.started() && self.ladder.done() && self.served_ok() {
            if let Some(peer) = self.disc.peer(&self.pin.id, now).copied() {
                (self.note)("lab peer: own rungs done, the stranger runs");
                self.stranger.start(now, peer.key, endpoint(peer.addr));
            }
        }
        self.stranger.on_deadline(now, &self.io, &mut self.sum.stranger);
    }

    /// Acts on the session's state: Established → bound to the admitted peer and the mux opens;
    /// Closed → a failed handshake backs the peer off, the call in flight is asked again.
    fn settle(&mut self, now: u64) {
        let Some(link) = self.link.as_mut() else { return };
        match link.session.state() {
            SessionState::Established if link.mux.is_none() => {
                let from = PeerAddr { ip: link.addr.ip().octets(), port: link.addr.port() };
                if self.disc.on_handshake_authenticated(now, &link.key, from).is_err() {
                    link.session.close();
                    return;
                }
                link.mux = Some(MuxHostEndpoint::new_authenticated());
                if self.sum.established == 0 {
                    self.sum.handshake_ms = now.saturating_sub(link.since) / MS;
                    self.sum.dialed = link.initiator;
                    (self.note)("lab peer: session up");
                }
                self.sum.established = self.sum.established.saturating_add(1);
            }
            SessionState::Closed(reason) => {
                let id = link.id;
                self.link = None;
                self.ladder.on_down();
                if matches!(reason, CloseReason::HandshakeTimeout | CloseReason::HandshakeFailed) {
                    let _ = self.disc.on_connect_failed(now, &id);
                }
            }
            _ => {}
        }
    }
}
