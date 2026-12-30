// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the TCP ops (RFC-0105 §2): `TCP_CONNECT`, `TCP_LISTEN`, `TCP_ACCEPT`, `SHUTDOWN`,
//! `CLOSE`. Each socket gets its own object (never reused); a listener keeps `backlog` library
//! sockets waiting on the port in every interface its address lives in, each with its object —
//! an established one raises `ACCEPTED`, `TCP_ACCEPT` hands its object out and a fresh one takes
//! its place. Results that need the wire (`CONNECTED`, `ERROR`, `CLOSED`) are events.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/sockets.rs` (connect/accept/data/FIN over `lo`, the port in
//!   use, the give-up), `tests/contract/sessions.rs` (`test_reject_socket_handle_of_another_session`),
//!   `tests/contract/policy.rs`
//!
//! INVARIANTS:
//! - Policy before anything is made: `net.connect` / `net.bind` for the kernel's sender id.
//! - A port is one listener's: a second `TCP_LISTEN` on an overlapping address is
//!   `ADDR_IN_USE`, whoever asks (the library itself would let both listen).
//! - Nothing is made that the session has no place for; a partly made listener is undone.

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{event, tcp as word};
use nexus_net::wire::{
    self, decode_sock, flags, status, ConnectBody, ListenBody, WireAddr, ADDR_LEN,
};
use nexus_net_os::engine::{EngineError, Which};
use nexus_net_os::store::TcpObject;
use nexus_net_os::tcp::{OpenError, TcpOptions};
use nexus_net_os::LibDuration;

use super::{Moved, Reply};
use crate::os::authz;
use crate::os::budget::{self, Object};
use crate::os::events::{ev, publish_phase};
use crate::os::state::{endpoints, Listener, Owner, Phase, Place, Sock, Stack, Sys, TcpSock};

/// The keep-alive interval of a socket that asked for one (`flags::KEEPALIVE`).
const KEEPALIVE_SECS: u64 = 30;

fn options(flag_bits: u8) -> TcpOptions {
    TcpOptions {
        nodelay: flag_bits & flags::NODELAY != 0,
        keep_alive: (flag_bits & flags::KEEPALIVE != 0)
            .then(|| LibDuration::from_secs(KEEPALIVE_SECS)),
    }
}

/// Whether two local addresses claim the same port for the same packets.
pub(super) fn overlaps(a: WireAddr, b: WireAddr) -> bool {
    a.port == b.port && (a.ip == b.ip || a.ip == [0; 4] || b.ip == [0; 4])
}

impl<K: Sys> Stack<K> {
    /// `TCP_CONNECT`: the socket and its object now, `CONNECTED` or `ERROR` as an event.
    pub(super) fn tcp_connect(&mut self, now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_TCP_CONNECT;
        // Port 0 is `PING`'s echo in the matcher (RFC-0105 §2): no transport op may name it, so
        // it never reaches policy from here.
        let c = match ConnectBody::decode(body) {
            Ok(c) if c.addr.port != 0 => c,
            Ok(_) => return self.malformed(OP, status::MALFORMED),
            Err(status) => return self.malformed(OP, status),
        };
        let (sender, epoch) = (self.sessions[si].sender, self.sessions[si].epoch);
        let Self { sys, admitted, counters, .. } = self;
        if !authz::admit_connect(sys, admitted, counters, sender, c.addr) {
            return Reply::status(OP, status::DENY);
        }
        let Some(index) = self.sessions[si].free_index() else {
            return Reply::status(OP, status::NO_BUFS);
        };
        // What the session's budget grants of the wish: those sizes or smaller, never a refusal.
        let (rx_log2, tx_log2) = self.grant(si, 0, (c.rx_log2, c.tx_log2), Object::Tcp);
        let Ok(object) = TcpObject::new(rx_log2, tx_log2) else {
            return Reply::status(OP, status::NO_BUFS);
        };
        let target = self.engine.target(c.addr.ip);
        let unaddressed = matches!(target, Which::Nic(n) if self.engine.addr(n).is_none());
        let r = match self.engine.tcp_connect(object, c.addr, options(c.flags)) {
            Ok(r) => r,
            Err(EngineError::NoDevice) => return Reply::status(OP, status::NO_ADDRESS),
            Err(EngineError::Open(OpenError::Full)) => return Reply::status(OP, status::NO_BUFS),
            // The library refused the endpoints: no source address yet, or a target that is
            // none (port 0, 0.0.0.0).
            Err(EngineError::Open(OpenError::Connect(_))) if unaddressed => {
                return Reply::status(OP, status::NO_ADDRESS)
            }
            Err(EngineError::Open(OpenError::Connect(_))) => {
                return self.malformed(OP, status::MALFORMED)
            }
            Err(EngineError::Open(_)) => return Reply::status(OP, status::IO),
        };
        // The protocol's give-up for the handshake (RFC-0105 §2 `give_up_ms`).
        let give_up = now.saturating_add(u64::from(c.give_up_ms).saturating_mul(1_000_000));
        if let Some(object) = self.engine.tcp_object(r) {
            // The peer is the address the client asked for; `local` follows at `CONNECTED`.
            object.header().write(word::PEER, &c.addr.encode());
        }
        let sock = TcpSock { r, phase: Phase::default(), give_up_at: Some(give_up) };
        let handle = self.sessions[si].put(index, Sock::Tcp(sock));
        self.owners.set_tcp(r, Owner { epoch, index: index as u8 });
        self.note_deadline(give_up);
        Reply::sock(OP, epoch, handle, Moved::Tcp(r))
    }

    /// One backlog place of a listener in `which`: a fresh object of the granted `sizes`, a
    /// library socket waiting.
    fn open_place(
        &mut self,
        local: WireAddr,
        opts: TcpOptions,
        sizes: (u8, u8),
        which: Which,
    ) -> Option<Place> {
        let object = TcpObject::new(sizes.0, sizes.1).ok()?;
        let r = self.engine.tcp_listen(object, local, which, opts).ok()?;
        Some(Place { r, phase: Phase::default() })
    }

    /// Whether another listener (of any session) holds `local`'s port.
    fn tcp_port_taken(&self, local: WireAddr) -> bool {
        self.sessions.iter().flat_map(|s| s.socks.iter().flatten()).any(|entry| match &entry.sock {
            Sock::Listener(l) => overlaps(l.local, local),
            _ => false,
        })
    }

    /// `TCP_LISTEN`.
    pub(super) fn tcp_listen(&mut self, _now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_TCP_LISTEN;
        let l = match ListenBody::decode(body) {
            Ok(l) if l.addr.port != 0 => l,
            Ok(_) => return self.malformed(OP, status::MALFORMED),
            Err(status) => return self.malformed(OP, status),
        };
        let (sender, epoch) = (self.sessions[si].sender, self.sessions[si].epoch);
        let Self { sys, admitted, counters, .. } = self;
        if !authz::admit_bind(sys, admitted, counters, sender, l.addr) {
            return Reply::status(OP, status::DENY);
        }
        if self.tcp_port_taken(l.addr) {
            return Reply::status(OP, status::ADDR_IN_USE);
        }
        let Some(index) = self.sessions[si].free_index() else {
            return Reply::status(OP, status::NO_BUFS);
        };
        let (opts, wish) = (options(l.flags), (l.rx_log2, l.tx_log2));
        let mut places = alloc::vec::Vec::new();
        // What the places made here hold above the floor: they are not in the session's table
        // before the listener is, and each one's grant counts those before it.
        let mut made = 0usize;
        for which in self.engine.listen_ifaces(l.addr.ip) {
            for _ in 0..l.backlog {
                let sizes = self.grant(si, made, wish, Object::Tcp);
                match self.open_place(l.addr, opts, sizes, which) {
                    Some(place) => {
                        made += budget::above(Object::Tcp, sizes);
                        places.push(place);
                    }
                    None => {
                        for place in &places {
                            let _ = self.engine.tcp_close(place.r);
                        }
                        return Reply::status(OP, status::NO_BUFS);
                    }
                }
            }
        }
        for place in &places {
            self.owners.set_tcp(place.r, Owner { epoch, index: index as u8 });
        }
        let listener =
            Listener { local: l.addr, opts, rx_log2: l.rx_log2, tx_log2: l.tx_log2, places };
        let handle = self.sessions[si].put(index, Sock::Listener(listener));
        Reply::sock(OP, epoch, handle, Moved::None)
    }

    /// `TCP_ACCEPT`: `OK` with an established connection's socket and object, or `EMPTY`.
    pub(super) fn tcp_accept(&mut self, _now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_TCP_ACCEPT;
        let raw = match decode_sock(body) {
            Ok(raw) => raw,
            Err(status) => return self.malformed(OP, status),
        };
        let Some(li) = self.resolve_sock(si, raw) else {
            return Reply::status(OP, status::NOT_FOUND);
        };
        let epoch = self.sessions[si].epoch;
        let free = self.sessions[si].free_index();
        let session = &mut self.sessions[si];
        let Some(Sock::Listener(listener)) = session.socks[li].as_mut().map(|e| &mut e.sock) else {
            return self.malformed(OP, status::MALFORMED);
        };
        let Some(at) = listener.places.iter().position(|p| p.phase.established) else {
            return Reply::status(OP, status::EMPTY);
        };
        let Some(index) = free else {
            // The connection keeps its place until the session has room for it.
            return Reply::status(OP, status::NO_BUFS);
        };
        let place = listener.places.swap_remove(at);
        let (local, opts, wish) =
            (listener.local, listener.opts, (listener.rx_log2, listener.tx_log2));
        let r = place.r;
        let mut phase = place.phase;
        let replay_readable = core::mem::take(&mut phase.readable);
        let handle = session.put(index, Sock::Tcp(TcpSock { r, phase, give_up_at: None }));
        // What happened before the socket had a handle is replayed as its first edges.
        if replay_readable {
            session.events.push(ev(event::READABLE, handle, 0, 0));
        }
        if phase.reset {
            session.events.push(ev(event::CLOSED, handle, 1, 0));
        } else if phase.eof {
            session.events.push(ev(event::CLOSED, handle, 0, 0));
        }
        self.owners.set_tcp(r, Owner { epoch, index: index as u8 });
        // A fresh place takes its turn (a refusal leaves the backlog one short, never the op).
        // The accepted socket is in the session's table by now: the grant counts it.
        let sizes = self.grant(si, 0, wish, Object::Tcp);
        if let Some(fresh) = self.open_place(local, opts, sizes, r.which) {
            self.owners.set_tcp(fresh.r, Owner { epoch, index: li as u8 });
            if let Some(Sock::Listener(l)) =
                self.sessions[si].socks[li].as_mut().map(|e| &mut e.sock)
            {
                l.places.push(fresh);
            }
        }
        let peer = endpoints(&self.engine, r).map_or([0u8; ADDR_LEN], |(_, peer)| peer.encode());
        Reply::accepted(epoch, handle, peer, r)
    }

    /// `SHUTDOWN`: FIN after what is committed.
    pub(super) fn shutdown(&mut self, _now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_SHUTDOWN;
        let raw = match decode_sock(body) {
            Ok(raw) => raw,
            Err(status) => return self.malformed(OP, status),
        };
        let Some(index) = self.resolve_sock(si, raw) else {
            return Reply::status(OP, status::NOT_FOUND);
        };
        let Self { sessions, engine, .. } = self;
        let Some(Sock::Tcp(tcp)) = sessions[si].socks[index].as_mut().map(|e| &mut e.sock) else {
            return Reply::status(OP, status::UNSUPPORTED);
        };
        if !tcp.phase.established || tcp.phase.done || !engine.tcp_shutdown(tcp.r) {
            return Reply::status(OP, status::NOT_CONNECTED);
        }
        tcp.phase.shut = true;
        publish_phase(engine, tcp.r, &tcp.phase);
        Reply::status(OP, status::OK)
    }

    /// `CLOSE`: the handle is gone at once; a standing connection is reset (or, after
    /// `SHUTDOWN`, finishes its FIN) before its object goes.
    pub(super) fn close(&mut self, now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_CLOSE;
        let raw = match decode_sock(body) {
            Ok(raw) => raw,
            Err(status) => return self.malformed(OP, status),
        };
        let Some(index) = self.resolve_sock(si, raw) else {
            return Reply::status(OP, status::NOT_FOUND);
        };
        let sender = self.sessions[si].sender;
        if let Some(entry) = self.sessions[si].take(index) {
            self.drop_sock(now, sender, entry.sock);
        }
        Reply::status(OP, status::OK)
    }
}
