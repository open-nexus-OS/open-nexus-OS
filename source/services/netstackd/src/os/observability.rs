// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: netstackd's UART lines as text — the address markers, the refusal line, the stats
//! line. Pure formatting: what a line says is decided where the event happens; a marker is
//! written only after the behaviour it names (CLAUDE.md `no-fake-green`).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (the `net: …` strings are marker contracts)
//! TEST_COVERAGE: `tests/contract/attach.rs`, `tests/contract/policy.rs` (the lines as the recorder saw them)
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use alloc::format;
use alloc::string::String;
use core::fmt;

/// An IPv4 address as `a.b.c.d`.
pub(crate) struct Ip(pub [u8; 4]);

impl fmt::Display for Ip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

/// `net: dhcp bound <ip>/<prefix> gw=<ip|none>` — a lease was applied.
pub(crate) fn dhcp_bound(addr: [u8; 4], prefix: u8, gateway: Option<[u8; 4]>) -> String {
    match gateway {
        Some(gw) => format!("net: dhcp bound {}/{prefix} gw={}", Ip(addr), Ip(gw)),
        None => format!("net: dhcp bound {}/{prefix} gw=none", Ip(addr)),
    }
}

/// `net: static address <ip>/<prefix> (profile <name>)` — a declared profile was applied.
pub(crate) fn static_address(addr: [u8; 4], prefix: u8, profile: &str) -> String {
    format!("net: static address {}/{prefix} (profile {profile})", Ip(addr))
}

/// `net: smoltcp iface up <ip>` — the interface carries that address.
pub(crate) fn iface_up(addr: [u8; 4]) -> String {
    format!("net: smoltcp iface up {}", Ip(addr))
}

/// `!cap-deny: enforcer=netstackd class=net.connect dst=<a.b.c.d>:<p> subject=0x<sid>` /
/// `… class=net.bind port=<p> addr=<loopback|any> subject=0x<sid>` — the greppable refusal
/// line (same shape as `nexus_ipc::policyd::authorize`).
pub(crate) fn cap_deny(subject: u64, connect: bool, addr: [u8; 4], port: u16, any: bool) -> String {
    if connect {
        format!(
            "!cap-deny: enforcer=netstackd class=net.connect dst={}:{port} subject=0x{subject:016x}",
            Ip(addr)
        )
    } else {
        let class = if any { "any" } else { "loopback" };
        format!(
            "!cap-deny: enforcer=netstackd class=net.bind port={port} addr={class} subject=0x{subject:016x}"
        )
    }
}

/// What the stats line reports (the copy counters are the P3 gate's evidence).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub sessions: usize,
    pub tcp_rx: u64,
    pub tcp_tx: u64,
    pub tx_moved: u64,
    pub udp_rx_copies: u64,
    pub udp_tx_copies: u64,
    pub denied: u32,
    pub foreign: u32,
    pub malformed: u32,
    pub overflow: u32,
    /// Datagrams client sockets dropped: not from a remote they were admitted to reach.
    pub unsolicited: u64,
}

/// `netstackd: stats (sessions= tcp_rx= tcp_tx= tx_moved= udp_copies=<rx>/<tx> denied=
/// foreign= malformed= overflow= unsolicited=)`.
pub(crate) fn stats(s: &Stats) -> String {
    format!(
        "netstackd: stats (sessions={} tcp_rx={} tcp_tx={} tx_moved={} udp_copies={}/{} denied={} foreign={} malformed={} overflow={} unsolicited={})",
        s.sessions,
        s.tcp_rx,
        s.tcp_tx,
        s.tx_moved,
        s.udp_rx_copies,
        s.udp_tx_copies,
        s.denied,
        s.foreign,
        s.malformed,
        s.overflow,
        s.unsolicited
    )
}
