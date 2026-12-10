// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: how the NIC gets its address (RFC-0105 §2 "Timers", ADR-0026's matrix,
//! `docs/network/address-matrix.md`): a DECLARED table MAC → static address for the 2-VM
//! harness's two nodes, DHCP for every other MAC. There is no fallback by deadline — an
//! address is either declared or leased. The address events of the engine become the address
//! markers and an `ADDR` event for every session.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (the marker strings are contracts)
//! TEST_COVERAGE: `tests/contract/attach.rs` (the profile per MAC, the lines, the `ADDR` event)

use nexus_net::layout::{event, Event, SESSION_SOCK};
use nexus_net_os::dhcp::{AddrProfile, AddrState};
use nexus_net_os::engine::addr_words;

use super::observability;
use super::state::{Stack, Sys};

/// The name the static profile's marker carries.
pub const PROFILE: &str = "os2vm";

/// A node of the 2-VM harness: its NIC and the address it is declared to hold.
struct Node {
    mac: [u8; 6],
    addr: [u8; 4],
    prefix: u8,
}

/// `tools/os2vm.sh` starts node A and node B with these MACs (`A_MAC`, `B_MAC`); the harness's
/// wire has no DHCP server and no gateway.
const NODES: &[Node] = &[
    Node { mac: [0x52, 0x54, 0x00, 0x12, 0x34, 0x0a], addr: [10, 42, 0, 10], prefix: 24 },
    Node { mac: [0x52, 0x54, 0x00, 0x12, 0x34, 0x0b], addr: [10, 42, 0, 11], prefix: 24 },
];

/// The address profile of the NIC with `mac`.
pub fn profile_for(mac: [u8; 6]) -> AddrProfile {
    match NODES.iter().find(|n| n.mac == mac) {
        Some(n) => AddrProfile::Static { addr: n.addr, prefix: n.prefix, gateway: None },
        None => AddrProfile::Dhcp,
    }
}

impl<K: Sys> Stack<K> {
    /// The NIC's address changed: the markers (after the address is applied — the engine
    /// raises this only then) and `ADDR` for every session.
    pub(crate) fn on_addr(&mut self, state: AddrState, up: bool) {
        if !up {
            self.marks.address_due = None;
            self.sys.line("net: address lost");
        } else if self.marks.iface_ok {
            self.address_lines(&state);
        } else {
            // A declared address is applied at attach, before the driver's doorbell arrived:
            // its lines follow the link marker, in every boot the same order.
            self.marks.address_due = Some(state);
        }
        let (a, b) = addr_words(&state, up);
        for session in &mut self.sessions {
            session.events.push(Event { kind: event::ADDR, flags: 0, sock: SESSION_SOCK, a, b });
        }
    }

    /// The address markers of an address the interface carries.
    pub(crate) fn address_lines(&mut self, state: &AddrState) {
        let line = if state.leased {
            observability::dhcp_bound(state.addr, state.prefix, state.gateway)
        } else {
            observability::static_address(state.addr, state.prefix, PROFILE)
        };
        self.sys.line(&line);
        self.sys.line(&observability::iface_up(state.addr));
        if !self.marks.settled {
            self.marks.settled = true;
            self.sys.settled();
        }
    }
}
