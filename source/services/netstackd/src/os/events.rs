// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a session's event ring (RFC-0105 §2 "Session object") and the mapping from what a
//! turn of the engine raised to the session events of the socket's owner. The stack is the
//! ring's ONE producer; a publish that finds the client asleep (`cons_need_wake`, RFC-0125) asks
//! for one notify of the event endpoint, sent once at the end of the turn. A full ring drops the
//! event and counts `overflow` — every event is an edge of a level in the socket's header.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/contract/sockets.rs`, `tests/contract/sessions.rs` (host)
//!
//! INVARIANTS:
//! - An event goes only to the session that owns the socket (the reverse index, by epoch).
//! - The stack-written header words of a TCP object come from the private `Phase`, never from
//!   a word read back.
//! - A ring whose client index is out of bounds is dead: that session is closed, nobody else.

use alloc::rc::Rc;

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::{Producer, Ring};
use nexus_net::layout::{
    event, tcp as word, Event, EVENT_BYTES, EVENT_RING_BASE, EVENT_SLOTS, SESSION_BYTES,
    SESSION_OVERFLOW, SESSION_SOCK,
};
use nexus_net::window;
use nexus_net::wire::status;
use nexus_net_os::dns::ResolveDone;
use nexus_net_os::engine::{Engine, EngineEvent, TcpRef};
use nexus_net_os::icmp::PingDone;
use nexus_net_os::store::SharedObject;
use nexus_net_os::tcp::Published;
use nexus_net_os::udp::{UdpEdges, UdpId};
use nexus_net_os::TcpState;

use super::state::{endpoints, Cap, End, Phase, Session, Sock, SockHandle, Stack, Sys};

/// A session's object and the producing end of its event ring.
pub(crate) struct Events {
    object: Rc<SharedObject>,
    ring: Producer<Rc<SharedObject>>,
    /// The SEND right of the client's event endpoint (moved with `OPEN`).
    pub endpoint: Cap,
    overflow: u32,
    wake: bool,
    broken: bool,
}

impl Events {
    /// A fresh session object with an empty ring; `None` = the kernel refused the memory.
    pub(crate) fn new(endpoint: Cap) -> Option<Self> {
        let object = Rc::new(SharedObject::new(SESSION_BYTES).ok()?);
        let ring = Ring::init(object.clone(), EVENT_RING_BASE, EVENT_BYTES, EVENT_SLOTS).ok()?;
        let ring = ring.into_producer();
        Some(Self { object, ring, endpoint, overflow: 0, wake: false, broken: false })
    }

    /// The session object (its capability moves with the `OPEN` answer).
    pub(crate) fn object(&self) -> &SharedObject {
        &self.object
    }

    /// Queues one event. A full ring drops it and counts; a broken ring takes nothing more.
    pub(crate) fn push(&mut self, event: Event) {
        if self.broken {
            return;
        }
        match self.ring.free() {
            Ok(0) => {
                self.overflow = self.overflow.wrapping_add(1);
                self.object.store32(SESSION_OVERFLOW, self.overflow);
            }
            Ok(_) => {
                let written = self.ring.slot_write(0, &event.encode()).is_ok();
                match (written, self.ring.publish(1)) {
                    (true, Ok(sleeps)) => self.wake |= sleeps,
                    _ => self.broken = true,
                }
            }
            Err(_) => self.broken = true,
        }
    }

    /// `true` once after a publish found the client asleep: send ONE notify.
    pub(crate) fn take_wake(&mut self) -> bool {
        core::mem::take(&mut self.wake)
    }

    /// The client moved its index out of bounds: the session is closed.
    pub(crate) fn broken(&self) -> bool {
        self.broken
    }

    /// Events dropped on a full ring so far.
    pub(crate) fn overflow(&self) -> u32 {
        self.overflow
    }

    /// Before the stack parks: a client that changes a socket word from now on sends `KICK`.
    pub(crate) fn arm_kick(&self) {
        window::arm_kick(&*self.object);
    }
}

pub(crate) fn ev(kind: u8, sock: SockHandle, a: u32, b: u32) -> Event {
    Event { kind, flags: 0, sock: sock.raw(), a, b }
}

/// Writes the header's `state` word from the shadow.
pub(crate) fn publish_phase(engine: &Engine, r: TcpRef, phase: &Phase) {
    if let Some(object) = engine.tcp_object(r) {
        object.header().store32(word::STATE, phase.bits());
    }
}

/// Writes the header's addresses once the connection stands (see [`endpoints`]).
fn publish_addresses(engine: &Engine, r: TcpRef) {
    if let (Some(object), Some((local, peer))) = (engine.tcp_object(r), endpoints(engine, r)) {
        object.header().write(word::LOCAL, &local.encode());
        object.header().write(word::PEER, &peer.encode());
    }
}

/// The edges of one state change of a connected socket, as events for `handle`.
fn raise_end(events: &mut Events, engine: &Engine, r: TcpRef, handle: SockHandle, end: End) {
    match end {
        End::Fin => events.push(ev(event::CLOSED, handle, 0, 0)),
        End::Reset => events.push(ev(event::CLOSED, handle, 1, 0)),
        End::Refused => {
            if let Some(object) = engine.tcp_object(r) {
                object.header().store32(word::ERROR, u32::from(status::IO));
            }
            events.push(ev(event::ERROR, handle, u32::from(status::IO), 0));
        }
    }
}

impl<K: Sys> Stack<K> {
    /// One thing a turn raised → the events of the session that owns the socket.
    pub(crate) fn on_engine_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::Tcp { sock, published } => self.on_tcp_edges(sock, published),
            EngineEvent::TcpState { sock, state } => self.on_tcp_state(sock, state),
            EngineEvent::Udp { sock, edges } => self.on_udp_edges(sock, edges),
            EngineEvent::Addr { nic, change } => self.on_addr(nic, change),
            EngineEvent::Ping(done) => self.on_ping(done),
            EngineEvent::Resolved(done) => self.on_resolved(done),
        }
    }

    fn on_tcp_edges(&mut self, r: TcpRef, published: Published) {
        let Some((si, index)) = self.locate_tcp(r) else { return };
        let Self { sessions, engine, .. } = self;
        let Session { socks, events, .. } = &mut sessions[si];
        let Some(entry) = socks.get_mut(index).and_then(Option::as_mut) else { return };
        let handle = entry.handle;
        match &mut entry.sock {
            Sock::Tcp(tcp) if tcp.r == r => {
                if published.readable {
                    events.push(ev(event::READABLE, handle, 0, 0));
                }
                if published.writable {
                    events.push(ev(event::WRITABLE, handle, 0, 0));
                }
                if published.aborted && !tcp.phase.done {
                    tcp.phase.done = true;
                    tcp.phase.reset = true;
                    tcp.give_up_at = None;
                    publish_phase(engine, r, &tcp.phase);
                    events.push(ev(event::CLOSED, handle, 1, 0));
                }
            }
            // A backlog place has no handle yet: its levels are replayed when it is accepted.
            Sock::Listener(listener) => {
                if let Some(place) = listener.places.iter_mut().find(|p| p.r == r) {
                    place.phase.readable |= published.readable;
                    if published.aborted && !place.phase.done {
                        place.phase.done = true;
                        place.phase.reset = true;
                        publish_phase(engine, r, &place.phase);
                    }
                }
            }
            _ => {}
        }
    }

    fn on_tcp_state(&mut self, r: TcpRef, state: TcpState) {
        let Some((si, index)) = self.locate_tcp(r) else { return };
        let Self { sessions, engine, .. } = self;
        let Session { socks, events, .. } = &mut sessions[si];
        let Some(entry) = socks.get_mut(index).and_then(Option::as_mut) else { return };
        let handle = entry.handle;
        match &mut entry.sock {
            Sock::Tcp(tcp) if tcp.r == r => {
                let (opened, end) = tcp.phase.observe(state);
                if opened {
                    tcp.give_up_at = None;
                    publish_addresses(engine, r);
                }
                publish_phase(engine, r, &tcp.phase);
                if opened {
                    events.push(ev(event::CONNECTED, handle, 0, 0));
                }
                if let Some(end) = end {
                    tcp.give_up_at = None;
                    raise_end(events, engine, r, handle, end);
                }
            }
            Sock::Listener(listener) => {
                let Some(place) = listener.places.iter_mut().find(|p| p.r == r) else { return };
                let (opened, _end) = place.phase.observe(state);
                if opened {
                    publish_addresses(engine, r);
                }
                publish_phase(engine, r, &place.phase);
                if opened {
                    // `sock` = the listener: `TCP_ACCEPT` hands the connection out.
                    events.push(ev(event::ACCEPTED, handle, 0, 0));
                }
            }
            _ => {}
        }
    }

    fn on_udp_edges(&mut self, id: UdpId, edges: UdpEdges) {
        let Some(owner) = self.owners.udp(id) else { return };
        let Some(si) = self.session_by_epoch(owner.epoch) else { return };
        let session = &mut self.sessions[si];
        let Some(handle) = session.handle_at(usize::from(owner.index)) else { return };
        if edges.readable {
            session.events.push(ev(event::READABLE, handle, 0, 0));
        }
        if edges.writable {
            session.events.push(ev(event::WRITABLE, handle, 0, 0));
        }
    }

    fn on_ping(&mut self, done: PingDone) {
        let Some(at) = self.pings.iter().position(|p| p.tag == done.tag) else { return };
        let rec = self.pings.swap_remove(at);
        if let Some(si) = self.session_by_epoch(rec.epoch) {
            let event = Event {
                kind: event::PING,
                flags: 0,
                sock: SESSION_SOCK,
                a: rec.client,
                b: done.rtt_us,
            };
            self.sessions[si].events.push(event);
        }
    }

    fn on_resolved(&mut self, done: ResolveDone) {
        let Some(at) = self.resolves.iter().position(|p| p.tag == done.tag) else { return };
        let rec = self.resolves.swap_remove(at);
        if let Some(si) = self.session_by_epoch(rec.epoch) {
            let (flags, b) = match done.addr {
                Some(addr) => (status::OK, u32::from_le_bytes(addr)),
                None => (status::NOT_FOUND, 0),
            };
            let event =
                Event { kind: event::RESOLVED, flags, sock: SESSION_SOCK, a: rec.client, b };
            self.sessions[si].events.push(event);
        }
    }

    /// The end of a turn: one notify for every session whose client slept through a publish;
    /// a session whose ring the client broke is closed.
    pub(crate) fn flush_events(&mut self, now: u64) {
        let mut at = 0;
        while at < self.sessions.len() {
            if self.sessions[at].events.broken() {
                self.counters.sessions_broken = self.counters.sessions_broken.wrapping_add(1);
                self.sys.line("netstackd: session closed (its event ring was broken)");
                self.close_session(now, at, None);
                continue;
            }
            if self.sessions[at].events.take_wake() {
                let endpoint = self.sessions[at].events.endpoint;
                self.sys.notify(endpoint);
            }
            at += 1;
        }
    }
}
