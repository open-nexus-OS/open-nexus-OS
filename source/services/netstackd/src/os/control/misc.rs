// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the ops that name no socket (RFC-0105 §2): `PING` (the result is a `PING` event on
//! `SESSION_SOCK`), `IF_INFO` (the interface's levels), `RESOLVE` (one A record; the result
//! is a `RESOLVED` event on `SESSION_SOCK`) and `RADIO` (the radio driver's desk; the table is
//! `nexus_net::wire`'s radio module). `RADIO`'s order: the body, `net.survey` of the sender,
//! then whether a desk is held. `RESOLVE`'s order: the name's bounds and syntax,
//! a name server known, `net.connect` of the sender to every known server on port 53 (a subject
//! that may not connect out may not send names out), the query table — all before the library
//! sees the name.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/sockets.rs` (ping over `lo`), `tests/contract/attach.rs`
//!   (`IF_INFO`), `tests/contract/policy.rs`, `tests/contract/resolve.rs`,
//!   `tests/contract/radio.rs` (`RADIO`: the gate, `EMPTY`, the held generation)

use nexus_net::wire::{self, status, PingBody, ResolveBody, WireAddr};
use nexus_net_os::dns::{ResolveError, MAX_QUERIES};
use nexus_net_os::engine::NicId;
use nexus_net_os::icmp::MAX_PINGS;

use super::{Moved, Reply};
use crate::os::authz;
use crate::os::ifaces::RADIO;
use crate::os::state::{Outstanding, Stack, Sys};

impl<K: Sys> Stack<K> {
    /// `PING`: `net.connect` to the address (echo = port 0, which only a rule naming `echo`
    /// admits), then one echo with its give-up.
    pub(super) fn ping(&mut self, now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_PING;
        let p = match PingBody::decode(body) {
            Ok(p) => p,
            Err(status) => return self.malformed(OP, status),
        };
        let (sender, epoch) = (self.sessions[si].sender, self.sessions[si].epoch);
        let Self { sys, admitted, counters, .. } = self;
        if !authz::admit_connect(sys, admitted, counters, sender, WireAddr { ip: p.ip, port: 0 }) {
            return Reply::status(OP, status::DENY);
        }
        if self.pings.len() >= MAX_PINGS {
            return Reply::status(OP, status::NO_BUFS);
        }
        self.tags = self.tags.wrapping_add(1);
        let tag = self.tags;
        // The echo carries the sequence's low 16 bits; the event carries the client's value.
        if self.engine.ping(p.ip, p.seq as u16, p.give_up_ms, tag, now).is_err() {
            return Reply::status(OP, status::NO_BUFS);
        }
        self.pings.push(Outstanding { tag, epoch, client: p.seq });
        Reply::status(OP, status::OK)
    }

    /// `IF_INFO`: one interface's level (`level::if_info_now`), body `{ifindex}`, or empty
    /// for the one that leads (RFC-0137).
    pub(super) fn if_info(&mut self, now: u64, _si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_IF_INFO;
        let index = match body {
            [] => Some(self.default_iface()),
            [index] => NicId::new(*index),
            _ => return self.malformed(OP, status::MALFORMED),
        };
        match index {
            Some(nic) => Reply::with_body(OP, status::OK, &self.if_info_now(nic, now).encode()),
            None => Reply::status(OP, status::NOT_FOUND),
        }
    }

    /// `RESOLVE`: one A record of a checked name from the leading interface's name
    /// servers.
    pub(super) fn resolve(&mut self, now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_RESOLVE;
        let Ok(q) = ResolveBody::decode(body) else {
            return self.malformed(OP, status::MALFORMED);
        };
        let Ok(name) = core::str::from_utf8(q.name) else {
            return self.malformed(OP, status::MALFORMED);
        };
        let servers = self.engine.addr(self.default_iface()).map_or([[0; 4]; 2], |a| a.dns);
        if servers.iter().all(|s| *s == [0; 4]) {
            return Reply::status(OP, status::NOT_FOUND);
        }
        let (sender, epoch) = (self.sessions[si].sender, self.sessions[si].epoch);
        let Self { sys, admitted, counters, .. } = self;
        for server in servers.iter().filter(|s| **s != [0; 4]) {
            let to = WireAddr { ip: *server, port: 53 };
            if !authz::admit_connect(sys, admitted, counters, sender, to) {
                return Reply::status(OP, status::DENY);
            }
        }
        if self.resolves.len() >= MAX_QUERIES {
            return Reply::status(OP, status::NO_BUFS);
        }
        self.tags = self.tags.wrapping_add(1);
        let tag = self.tags;
        match self.engine.resolve(name, tag, now) {
            Ok(()) => {
                self.resolves.push(Outstanding { tag, epoch, client: q.tag });
                Reply::status(OP, status::OK)
            }
            Err(ResolveError::Busy) => Reply::status(OP, status::NO_BUFS),
            Err(ResolveError::NoServer) => Reply::status(OP, status::NOT_FOUND),
            Err(ResolveError::Name) => self.malformed(OP, status::MALFORMED),
        }
    }

    /// `RADIO`: introduces the radio's driver. The gate comes before anything that says
    /// whether a radio exists; a client that holds the generation that is gets no capability.
    pub(super) fn radio(&mut self, _now: u64, si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_RADIO;
        let have = match wire::decode_radio(body) {
            Ok(have) => have,
            Err(status) => return self.malformed(OP, status),
        };
        let sender = self.sessions[si].sender;
        let Self { sys, admitted, counters, marks, .. } = self;
        if !authz::admit_survey(sys, admitted, counters, marks, sender) {
            return Reply::status(OP, status::DENY);
        }
        let Some((generation, _held)) = self.desk(RADIO) else {
            return Reply::status(OP, status::EMPTY);
        };
        let mut reply = Reply::with_body(OP, status::OK, &wire::encode_radio(generation));
        if have != generation {
            reply.moved = Moved::Desk(RADIO);
        }
        reply
    }
}
