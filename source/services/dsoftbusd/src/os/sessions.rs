// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The bus's QUIC-v2 sessions (RFC-0128 §3, D2.1, D2.7–D2.10): a FIXED table of 16
//! slots (= the peer table's capacity) created at start; each slot drives one sans-IO
//! `transport::Session` over the one session socket, demultiplexed by (source address,
//! connection id). Roles come from the ids: the lower id of an admitted pair dials the address
//! of the peer's admitted announce; the higher id accepts a MSG1 only after
//! `Discovery::on_msg1` admitted its source (a stranger touches no slot). At the transition to
//! Established the handshake's key is bound to the peer (`on_handshake_authenticated`) and only
//! then the mux endpoint exists — no stream before authentication. A slot's byte buffers keep
//! their capacity across reopen; above 16 sessions the longest-idle one gives way.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the transport's rejects and recovery in dsoftbus-core (`tests/quic_v2_*`);
//!   QEMU: `dsoftbusd: identity bound peer=`, `dsoftbusd: session up peer=`, `dsoftbusd: bus stats`
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use dsoftbus_core::discovery::{DeviceId, Msg1Verdict, PeerAddr, PEER_CAPACITY};
use dsoftbus_core::mux_v2::{MuxHostEndpoint, StreamId};
use dsoftbus_core::transport::{
    CloseReason, Header, PacketType, Session, SessionState, Stats, MAX_DATAGRAM,
};
use nexus_net::wire::WireAddr;

use crate::os::bus_loop::Bus;
use crate::os::gateway::PkgHandles;
use crate::os::observability::{counter, line, trace};
use crate::os::streams::Serving;
use crate::os::{admission, local_calls};

/// Sessions at most (= the peer table, D2.10).
pub(crate) const MAX_SESSIONS: usize = 16;
const _: () = assert!(MAX_SESSIONS == PEER_CAPACITY);

/// Who a slot talks to and where.
#[derive(Clone, Copy)]
pub(crate) struct Bound {
    pub(crate) id: DeviceId,
    pub(crate) key: [u8; 32],
    pub(crate) addr: WireAddr,
    /// This node dialed (the session's initiator: it opens odd stream ids).
    pub(crate) initiator: bool,
}

/// One session slot.
pub(crate) struct Slot {
    pub(crate) peer: Option<Bound>,
    /// Boxed: a `Session` is ~9 KiB inline, the loop's stack is not the place for sixteen.
    pub(crate) session: Option<Box<Session>>,
    /// Exists only once the session is established AND bound to the admitted peer.
    pub(crate) mux: Option<MuxHostEndpoint>,
    /// Encoded mux frames the transport has not taken yet.
    pub(crate) tx: Vec<u8>,
    /// Transport bytes not framed yet.
    pub(crate) rx: Vec<u8>,
    /// Streams this node serves on the session.
    pub(crate) serving: Vec<Serving>,
    /// The principal's open pkgfs handles (end with the session).
    pub(crate) pkg: PkgHandles,
    next_stream: u32,
    pub(crate) last_active: u64,
}

impl Slot {
    pub(crate) fn new() -> Self {
        Self {
            peer: None,
            session: None,
            mux: None,
            tx: Vec::new(),
            rx: Vec::new(),
            serving: Vec::new(),
            pkg: PkgHandles::new(),
            next_stream: 1,
            last_active: 0,
        }
    }

    pub(crate) fn is_up(&self) -> bool {
        self.mux.is_some()
    }

    fn is_live(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.is_closed())
    }

    /// The next stream id this node opens (initiator odd, responder even).
    pub(crate) fn next_stream_id(&mut self) -> Option<StreamId> {
        let id = StreamId::new(self.next_stream)?;
        self.next_stream = self.next_stream.checked_add(2)?;
        Some(id)
    }

    /// Back to free; the byte buffers keep their capacity (no allocation per reopen).
    fn clear(&mut self) {
        self.peer = None;
        self.session = None;
        self.mux = None;
        self.tx.clear();
        self.rx.clear();
        self.serving.clear();
        self.pkg.clear();
        self.next_stream = 1;
    }
}

/// The slot of `id`, if one is bound to it.
pub(crate) fn slot_of(bus: &Bus, id: &DeviceId) -> Option<usize> {
    bus.slots.iter().position(|s| s.peer.as_ref().is_some_and(|p| p.id == *id))
}

/// A free slot, else the longest-idle one (its session gives way).
fn choose(bus: &mut Bus, now: u64) -> usize {
    if let Some(i) = bus.slots.iter().position(|s| s.peer.is_none()) {
        return i;
    }
    let i = (0..MAX_SESSIONS).min_by_key(|&i| bus.slots[i].last_active).unwrap_or(0);
    teardown(bus, i, now, None);
    i
}

/// Live sessions.
pub(crate) fn live(bus: &Bus) -> usize {
    bus.slots.iter().filter(|s| s.is_live()).count()
}

/// Makes sure a session with `id` is up or coming: `true` = up now. The lower id dials; the
/// higher id announces at once so the peer (the dialer) sees it and dials.
pub(crate) fn ensure(bus: &mut Bus, id: &DeviceId, now: u64) -> bool {
    if let Some(i) = slot_of(bus, id) {
        if bus.slots[i].is_up() && bus.slots[i].is_live() {
            return true;
        }
        if bus.slots[i].is_live() {
            return false;
        }
    }
    let initiates = bus.disc.as_ref().is_some_and(|d| d.initiates_to(id));
    if initiates {
        maybe_dial(bus, id, now);
    } else {
        admission::announce(bus);
    }
    false
}

/// Dials `id` if this node initiates to it, has no live session with it, and the peer is not
/// waiting out a backoff.
pub(crate) fn maybe_dial(bus: &mut Bus, id: &DeviceId, now: u64) {
    let Some(disc) = bus.disc.as_ref() else { return };
    if !disc.initiates_to(id) {
        return;
    }
    let (Some(target), Some(peer)) = (disc.dial_target(id, now), disc.peer(id, now)) else {
        return;
    };
    let key = peer.key;
    if let Some(i) = slot_of(bus, id) {
        if bus.slots[i].is_live() {
            return;
        }
        teardown(bus, i, now, None);
    }
    let Some(me) = bus.me.as_mut() else { return };
    let ident = me.handshake(key, now);
    let cid = me.next_cid();
    let i = choose(bus, now);
    let addr = WireAddr { ip: target.ip, port: target.port };
    let session = Box::new(Session::connect(cid, &ident));
    bind(bus, i, Bound { id: *id, key, addr, initiator: true }, session, now);
}

fn bind(bus: &mut Bus, i: usize, peer: Bound, session: Box<Session>, now: u64) {
    if !core::mem::replace(&mut bus.marks.transport, true) {
        trace("dsoftbusd: transport selected quic");
    }
    let slot = &mut bus.slots[i];
    slot.clear();
    slot.peer = Some(peer);
    slot.session = Some(session);
    slot.next_stream = if peer.initiator { 1 } else { 2 };
    slot.last_active = now;
}

/// One datagram of the session socket.
pub(crate) fn on_datagram(bus: &mut Bus, now: u64, from: WireAddr, bytes: &[u8]) {
    let Ok((hdr, _, _)) = Header::parse(bytes) else { return };
    let owner = bus.slots.iter().position(|s| {
        s.session.as_ref().is_some_and(|x| x.cid() == hdr.dcid)
            && s.peer.as_ref().is_some_and(|p| p.addr.ip == from.ip)
    });
    if let Some(i) = owner {
        let slot = &mut bus.slots[i];
        if let Some(s) = slot.session.as_mut() {
            // A refused datagram changes nothing and is counted in the session's stats.
            if s.on_datagram(now, bytes).is_ok() {
                slot.last_active = now;
            }
        }
        return;
    }
    if hdr.kind == PacketType::Msg1 {
        accept(bus, now, from, hdr, bytes);
    }
}

/// A MSG1 no slot owns: only from a live admitted peer's SESSION endpoint (the address and the
/// session port of its admitted announce), only if this node is that pair's responder, never
/// over a live established session (a spoofed MSG1 cannot evict one). Anything else is
/// refused before a slot is touched.
fn accept(bus: &mut Bus, now: u64, from: WireAddr, hdr: Header, bytes: &[u8]) {
    let Some(disc) = bus.disc.as_mut() else { return };
    let verdict = disc.on_msg1(now, from.ip);
    let endpoint = PeerAddr { ip: from.ip, port: from.port };
    let peer = disc
        .peers(now)
        .find(|p| p.addr == endpoint || p.candidate == Some(endpoint))
        .copied()
        .filter(|p| !disc.initiates_to(&p.id));
    let peer = match (verdict, peer) {
        (Msg1Verdict::Accept, Some(peer)) => peer,
        (Msg1Verdict::RateLimited, _) => return,
        // Not a live admitted peer's address, not its session port, or a pair this node dials.
        _ => {
            bus.refusals.msg1 = bus.refusals.msg1.saturating_add(1);
            if bus.refusals.msg1 <= 8 {
                line("dsoftbusd: msg1 refused (unadmitted)");
            }
            return;
        }
    };
    if let Some(i) = slot_of(bus, &peer.id) {
        if bus.slots[i].is_up() && bus.slots[i].is_live() {
            return;
        }
        teardown(bus, i, now, None);
    }
    let Some(me) = bus.me.as_mut() else { return };
    let ident = me.handshake(peer.key, now);
    let i = choose(bus, now);
    let bound = Bound { id: peer.id, key: peer.key, addr: from, initiator: false };
    bind(bus, i, bound, Box::new(Session::accept(hdr.dcid, &ident)), now);
    if let Some(s) = bus.slots[i].session.as_mut() {
        let _ = s.on_datagram(now, bytes);
    }
}

/// Closes the session with `id` (CLOSE leaves with the next transmit).
pub(crate) fn close_peer(bus: &mut Bus, id: &DeviceId) {
    if let Some(i) = slot_of(bus, id) {
        if let Some(s) = bus.slots[i].session.as_mut() {
            s.close();
        }
    }
}

/// The `transport` source's `next`: the earliest deadline of any session.
pub(crate) fn next_deadline(bus: &Bus) -> Option<u64> {
    bus.slots.iter().filter_map(|s| s.session.as_ref()?.next_deadline()).min()
}

/// The `transport` source's work: every session whose deadline is due.
pub(crate) fn on_deadline(bus: &mut Bus, now: u64) {
    for slot in bus.slots.iter_mut() {
        if let Some(s) = slot.session.as_mut() {
            if s.next_deadline().is_some_and(|at| at <= now) {
                s.on_deadline(now);
            }
        }
    }
}

/// Every datagram every session owes, to its peer's address.
pub(crate) fn transmit(bus: &mut Bus, now: u64) {
    let mut out = [0u8; MAX_DATAGRAM];
    for i in 0..MAX_SESSIONS {
        let Some(to) = bus.slots[i].peer.as_ref().map(|p| p.addr) else { continue };
        while let Some(n) =
            bus.slots[i].session.as_mut().and_then(|s| s.poll_transmit(now, &mut out))
        {
            let _ = bus.net.send_datagram(to, &out[..n]);
        }
    }
}

/// Acts on every session's state change: Established → bind and open the mux; Closed → the
/// stats line, its calls fail, the slot frees.
pub(crate) fn settle(bus: &mut Bus, now: u64) {
    for i in 0..MAX_SESSIONS {
        let Some(state) = bus.slots[i].session.as_ref().map(|s| s.state()) else { continue };
        match state {
            SessionState::Established if !bus.slots[i].is_up() => on_up(bus, i, now),
            SessionState::Closed(reason) => teardown(bus, i, now, Some(reason)),
            _ => {}
        }
    }
}

fn on_up(bus: &mut Bus, i: usize, now: u64) {
    let Some(peer) = bus.slots[i].peer else { return };
    let from = PeerAddr { ip: peer.addr.ip, port: peer.addr.port };
    let bound = bus.disc.as_mut().map(|d| d.on_handshake_authenticated(now, &peer.key, from));
    if !matches!(bound, Some(Ok(_))) {
        // Not (or no longer) an admitted peer with this key: the session closes.
        if let Some(s) = bus.slots[i].session.as_mut() {
            s.close();
        }
        return;
    }
    bus.slots[i].mux = Some(MuxHostEndpoint::new_authenticated());
    bus.slots[i].last_active = now;
    let id = peer.id.as_str();
    trace(&format!("dsoftbusd: identity bound peer={id}"));
    if !core::mem::replace(&mut bus.marks.auth, true) {
        trace("dsoftbusd: auth ok");
    }
    trace(&format!("dsoftbusd: session up peer={id} transport=quic"));
    if !core::mem::replace(&mut bus.marks.mux_up, true) {
        trace("dsoftbus:mux session up");
    }
    counter("dsoftbusd.session.ok");
    local_calls::on_session_up(bus, i, now);
}

/// Frees slot `i`: its calls fail, a failed handshake backs the peer off, a session that
/// existed prints its stats.
fn teardown(bus: &mut Bus, i: usize, now: u64, reason: Option<CloseReason>) {
    local_calls::fail_slot(bus, i);
    let slot = &mut bus.slots[i];
    let (Some(peer), Some(session)) = (slot.peer, slot.session.as_ref()) else {
        slot.clear();
        return;
    };
    let stats = session.stats();
    slot.clear();
    if matches!(reason, Some(CloseReason::HandshakeTimeout | CloseReason::HandshakeFailed)) {
        if let Some(d) = bus.disc.as_mut() {
            let _ = d.on_connect_failed(now, &peer.id);
        }
        local_calls::fail_waiting(bus, &peer.id);
    }
    stats_line(live(bus), &stats);
}

/// `dsoftbusd: bus stats (...)` — counts only.
pub(crate) fn stats_line(sessions: usize, s: &Stats) {
    line(&format!(
        "dsoftbusd: bus stats (sessions={sessions} retransmits={} lost={} pto={} send_full={} rejected={})",
        s.retransmits, s.lost, s.pto, s.send_full, s.rejected
    ));
}
