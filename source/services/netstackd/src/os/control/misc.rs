// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the ops that name no socket (RFC-0105 §2): `PING` (the result is a `PING` event on
//! `SESSION_SOCK`), `IF_INFO` (the interface's levels) and `RESOLVE` (reserved: `UNSUPPORTED`
//! until milestone step N2).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/sockets.rs` (ping over `lo`), `tests/contract/attach.rs`
//!   (`IF_INFO`), `tests/contract/policy.rs`

use nexus_net::wire::{self, status, PingBody, WireAddr};
use nexus_net_os::icmp::MAX_PINGS;

use super::{Reply, IF_CONFIGURED, IF_GATEWAY, IF_INFO_REPLY_LEN, IF_LEASED};
use crate::os::authz;
use crate::os::state::{PingRec, Stack, Sys};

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
        self.ping_tags = self.ping_tags.wrapping_add(1);
        let tag = self.ping_tags;
        // The echo carries the sequence's low 16 bits; the event carries the client's value.
        if self.engine.ping(p.ip, p.seq as u16, p.give_up_ms, tag, now).is_err() {
            return Reply::status(OP, status::NO_BUFS);
        }
        self.pings.push(PingRec { tag, epoch, seq: p.seq });
        Reply::status(OP, status::OK)
    }

    /// `IF_INFO`: link, MAC, address/prefix, gateway, two name servers.
    pub(super) fn if_info(&mut self, _now: u64, _si: usize, body: &[u8]) -> Reply {
        const OP: u8 = wire::OP_IF_INFO;
        if !body.is_empty() {
            return self.malformed(OP, status::MALFORMED);
        }
        let device = self.engine.device();
        let link = u32::from(device.is_some_and(|d| d.link_up()));
        let mac = device.map_or([0; 6], |d| d.mac());
        let mut out = [0u8; IF_INFO_REPLY_LEN];
        out[0..4].copy_from_slice(&link.to_le_bytes());
        out[4..10].copy_from_slice(&mac);
        if let Some(addr) = self.engine.addr() {
            out[10] = addr.prefix;
            out[11] = IF_CONFIGURED
                | if addr.leased { IF_LEASED } else { 0 }
                | if addr.gateway.is_some() { IF_GATEWAY } else { 0 };
            out[12..16].copy_from_slice(&addr.addr);
            out[16..20].copy_from_slice(&addr.gateway.unwrap_or([0; 4]));
            out[20..24].copy_from_slice(&addr.dns[0]);
            out[24..28].copy_from_slice(&addr.dns[1]);
        }
        Reply::with_body(OP, status::OK, &out)
    }

    /// `RESOLVE`: the frame is reserved.
    pub(super) fn resolve(&mut self, _now: u64, _si: usize, _body: &[u8]) -> Reply {
        Reply::status(wire::OP_RESOLVE, status::UNSUPPORTED)
    }
}
