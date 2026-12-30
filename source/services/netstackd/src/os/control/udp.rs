// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `UDP_BIND` and `UDP_JOIN` (RFC-0105 §2 "UDP socket object", "Multicast
//! membership"). `UDP_BIND` makes the socket and its object with the
//! two record rings. Records travel in the object, not through this endpoint; a record's
//! destination meets policy in the engine's admit hook (`authz::admit_record`) when it is not in
//! the socket's ring of admitted remotes (the engine's). A bind to port 0 makes a **client
//! socket**: the stack picks its port from the ephemeral range and asks no `net.bind` — it is
//! no exposure, it hears only from the remotes it was admitted to reach (the engine's filter).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/sockets.rs` (records over `lo`), `tests/contract/sessions.rs`
//!   (the port in use), `tests/contract/policy.rs` (`test_reject_udp_record_to_unadmitted_destination`,
//!   `client_udp_bind_asks_no_net_bind_and_picks_an_ephemeral_port`,
//!   `test_reject_client_udp_socket_hears_only_admitted_remotes`), `tests/contract/multicast.rs`
//!   (`UDP_JOIN`: the five rejects, the refcount, a group's datagram over the NIC)
//!
//! INVARIANTS:
//! - A fixed port: `net.bind` for the kernel's sender id before the socket is made.
//! - Port 0: no policy question; the port is the first free one from a rotating cursor in
//!   `EPHEMERAL_FIRST..=65535`, found within `MAX_UDP + 1` candidates (every UDP socket holds
//!   one port and there are at most `MAX_UDP < EPHEMERAL_PORTS` of them, const-asserted in
//!   nexus-net-os).
//! - A port is one UDP socket's: an overlapping second bind is `ADDR_IN_USE`, whoever asks.
//! - `UDP_JOIN`: a membership exists only for a `Bound` socket of the sender's session whose
//!   subject `net.connect` admits to (group, that port). Never for a client socket, never for a
//!   group outside 224/4. Refcounted in the engine, and left with the last member socket: every
//!   close, session close and eviction goes through `drop_sock` → `Engine::udp_close`. ≤ 4 groups
//!   per stack (the engine's table); above that, `NO_BUFS`, counted (`groups_full`).

use nexus_net::layout::{EPHEMERAL_FIRST, EPHEMERAL_PORTS};
use nexus_net::wire::{self, status, BindBody, JoinBody, WireAddr};
use nexus_net_os::udp::{JoinError, UdpError, UdpKind, MAX_UDP};

use super::tcp::overlaps;
use super::{Moved, Reply};
use crate::os::authz;
use crate::os::budget::Object;
use crate::os::state::{Owner, Sock, Stack, Sys, UdpSock};

impl<K: Sys> Stack<K> {
    fn udp_port_taken(&self, local: WireAddr) -> bool {
        self.sessions.iter().flat_map(|s| s.socks.iter().flatten()).any(|entry| match &entry.sock {
            Sock::Udp(u) => overlaps(u.local, local),
            _ => false,
        })
    }

    /// A free ephemeral port on `ip` for a client socket (bounded: `MAX_UDP + 1` candidates).
    fn ephemeral_udp(&mut self, ip: [u8; 4]) -> Option<WireAddr> {
        for _ in 0..=MAX_UDP {
            self.udp_cursor = (self.udp_cursor + 1) % EPHEMERAL_PORTS;
            let local = WireAddr { ip, port: EPHEMERAL_FIRST + self.udp_cursor };
            if !self.udp_port_taken(local) {
                return Some(local);
            }
        }
        None
    }

    /// `UDP_BIND`.
    pub(super) fn udp_bind(&mut self, _now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_UDP_BIND;
        let b = match BindBody::decode(body) {
            Ok(b) => b,
            Err(status) => return self.malformed(OP, status),
        };
        let (sender, epoch) = (self.sessions[si].sender, self.sessions[si].epoch);
        let kind = if b.addr.port == 0 { UdpKind::Client } else { UdpKind::Bound };
        if kind == UdpKind::Bound {
            let Self { sys, admitted, counters, .. } = self;
            if !authz::admit_bind(sys, admitted, counters, sender, b.addr) {
                return Reply::status(OP, status::DENY);
            }
            if self.udp_port_taken(b.addr) {
                return Reply::status(OP, status::ADDR_IN_USE);
            }
        }
        let Some(index) = self.sessions[si].free_index() else {
            return Reply::status(OP, status::NO_BUFS);
        };
        let local = match kind {
            UdpKind::Bound => b.addr,
            UdpKind::Client => match self.ephemeral_udp(b.addr.ip) {
                Some(local) => local,
                None => return Reply::status(OP, status::NO_BUFS),
            },
        };
        // What the session's budget grants of the wish: those sizes or smaller, never a refusal.
        let (rx_log2, tx_log2) = self.grant(si, 0, (b.rx_log2, b.tx_log2), Object::Udp);
        let id = match self.engine.udp_bind(local, rx_log2, tx_log2, kind) {
            Ok(id) => id,
            Err(UdpError::Range) => return self.malformed(OP, status::MALFORMED),
            Err(UdpError::Full | UdpError::NoMemory) => return Reply::status(OP, status::NO_BUFS),
            Err(UdpError::AddrInUse) => return Reply::status(OP, status::ADDR_IN_USE),
        };
        let sock = UdpSock { id, local, kind, deny_lines: 0 };
        let handle = self.sessions[si].put(index, Sock::Udp(sock));
        self.owners.set_udp(id, Owner { epoch, index: index as u8 });
        Reply::sock(OP, epoch, handle, Moved::Udp(id))
    }

    /// `UDP_JOIN`: multicast membership for a fixed-port UDP socket of THIS session, admitted as
    /// `net.connect` to (group, the socket's port). Checks before policy: the body (a group
    /// outside 224/4 is `MALFORMED`), the handle (in this session only), the kind (a client
    /// socket is `DENY`, no question asked). The table full is `NO_BUFS`, counted.
    pub(super) fn udp_join(&mut self, now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_UDP_JOIN;
        let join = match JoinBody::decode(body) {
            Ok(join) => join,
            Err(status) => return self.malformed(OP, status),
        };
        let Some(index) = self.resolve_sock(si, join.sock) else {
            return Reply::status(OP, status::NOT_FOUND);
        };
        let sender = self.sessions[si].sender;
        let Some(Sock::Udp(udp)) = self.sessions[si].socks[index].as_ref().map(|e| &e.sock) else {
            return Reply::status(OP, status::UNSUPPORTED);
        };
        let (id, port) = (udp.id, udp.local.port);
        if udp.kind != UdpKind::Bound {
            self.counters.join_refused = self.counters.join_refused.wrapping_add(1);
            return Reply::status(OP, status::DENY);
        }
        let to = WireAddr { ip: join.group, port };
        let Self { sys, admitted, counters, .. } = self;
        if !authz::admit_join(sys, admitted, counters, sender, to) {
            return Reply::status(OP, status::DENY);
        }
        match self.engine.udp_join(id, join.group, now) {
            Ok(()) => Reply::status(OP, status::OK),
            Err(JoinError::Full) => {
                self.counters.groups_full = self.counters.groups_full.wrapping_add(1);
                Reply::status(OP, status::NO_BUFS)
            }
            Err(JoinError::NotMulticast) => self.malformed(OP, status::MALFORMED),
            Err(JoinError::Client) => Reply::status(OP, status::DENY),
            Err(JoinError::NoSocket) => Reply::status(OP, status::NOT_FOUND),
        }
    }
}
