// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which interface a remote address is reached over and which ones a listener lives
//! in (RFC-0137). The configuration role (netstackd) says which NICs are up and which one is
//! the default ([`Routes`]); the engine holds the addresses. Pure: one snapshot ([`RouteMap`])
//! per turn or call, no library type.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below, `tests/through/two_nics.rs`
//!
//! INVARIANTS:
//! - `127/8` and every own address go to `lo`, whichever NIC holds it.
//! - A NIC that is up and whose prefix holds the target beats the default; of two such NICs
//!   (one subnet behind both) the default is taken.
//! - A socket bound to an address sends only by the interface that owns that address
//!   ([`RouteMap::may_send`]).

use super::{Engine, NicId, Which, MAX_NICS};
use crate::dhcp::AddrState;

/// What the configuration role decided: the NICs whose link is up, and the default one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Routes {
    pub up: [bool; MAX_NICS],
    pub default: Option<NicId>,
}

/// The addresses and the role's word at one moment.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RouteMap {
    pub own: [Option<AddrState>; MAX_NICS],
    pub attached: [bool; MAX_NICS],
    pub routes: Routes,
}

fn mask(prefix: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(prefix.min(32))).unwrap_or(0)
}

/// Whether `addr` is in the network `state` is configured for.
fn holds(state: &AddrState, addr: [u8; 4]) -> bool {
    let m = mask(state.prefix);
    u32::from_be_bytes(state.addr) & m == u32::from_be_bytes(addr) & m
}

impl RouteMap {
    /// The NIC that holds `addr` as its own.
    pub(crate) fn owner(&self, addr: [u8; 4]) -> Option<NicId> {
        NicId::ALL.into_iter().find(|n| self.own[n.idx()].is_some_and(|s| s.addr == addr))
    }

    /// The NIC everything without a nearer way takes: the role's default; without one the NIC
    /// that has an address (its link may be back in a moment), then one with a device.
    pub(crate) fn default_nic(&self) -> NicId {
        let first = |ok: &dyn Fn(usize) -> bool| NicId::ALL.into_iter().find(|n| ok(n.idx()));
        self.routes
            .default
            .or_else(|| first(&|i| self.attached[i] && self.own[i].is_some()))
            .or_else(|| first(&|i| self.attached[i]))
            .unwrap_or(NicId::FIRST)
    }

    /// The interface `addr` is reached over.
    pub(crate) fn target(&self, addr: [u8; 4]) -> Which {
        if addr[0] == 127 || self.owner(addr).is_some() {
            return Which::Lo;
        }
        let near = |n: &NicId| {
            self.routes.up[n.idx()] && self.own[n.idx()].is_some_and(|s| holds(&s, addr))
        };
        let default = self.default_nic();
        if near(&default) {
            return Which::Nic(default);
        }
        Which::Nic(NicId::ALL.into_iter().find(|n| near(n)).unwrap_or(default))
    }

    /// Whether a frame with source `from` may leave by `which` (`0.0.0.0` = the interface's own).
    pub(crate) fn may_send(&self, which: Which, from: [u8; 4]) -> bool {
        match which {
            _ if from == [0; 4] => true,
            Which::Lo => true,
            Which::Nic(n) => self.own[n.idx()].is_some_and(|s| s.addr == from),
        }
    }
}

impl Engine {
    /// The role's decision, before the turn it applies to.
    pub fn set_routes(&mut self, routes: Routes) {
        self.routes = routes;
    }

    /// The role's decision as the engine uses it now.
    pub fn routes(&self) -> Routes {
        self.routes
    }

    pub(crate) fn route_map(&self) -> RouteMap {
        let mut map = RouteMap { routes: self.routes, ..RouteMap::default() };
        for (i, port) in self.ports.iter().enumerate() {
            map.own[i] = port.dhcp.current();
            map.attached[i] = port.nic.as_ref().is_some_and(|n| n.phy.is_some());
        }
        map
    }

    /// The interface a remote address is reached over.
    pub fn target(&self, addr: [u8; 4]) -> Which {
        self.route_map().target(addr)
    }

    /// The NIC without a nearer way: name queries and everything beyond the own networks.
    pub fn default_nic(&self) -> NicId {
        self.route_map().default_nic()
    }

    /// The interfaces a listener's backlog places on `local` live in: `lo`, and the NICs that
    /// take inbound connections at all (the caller's policy, [`Engine::new`]).
    pub fn listen_ifaces(&self, local: [u8; 4]) -> alloc::vec::Vec<Which> {
        self.places(local, true)
    }

    /// The interfaces a UDP socket on `local` lives in. On a NIC closed for inbound it hears
    /// only from remotes it was admitted to reach (`udp`).
    pub fn udp_ifaces(&self, local: [u8; 4]) -> alloc::vec::Vec<Which> {
        self.places(local, false)
    }

    fn places(&self, local: [u8; 4], inbound_only: bool) -> alloc::vec::Vec<Which> {
        let map = self.route_map();
        let owner = map.owner(local);
        let mut out = alloc::vec::Vec::new();
        if local[0] != 127 {
            let on = |n: &NicId| owner.is_none_or(|o| o == *n);
            let open = |n: &NicId| !inbound_only || self.inbound[n.idx()];
            out.extend(NicId::ALL.into_iter().filter(|n| on(n) && open(n)).map(Which::Nic));
        }
        // An address nobody holds yet is no way to `lo`.
        if local[0] == 127 || local == [0; 4] || owner.is_some() {
            out.push(Which::Lo);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: NicId = NicId::ALL[0];
    const B: NicId = NicId::ALL[1];

    fn state(addr: [u8; 4], prefix: u8) -> Option<AddrState> {
        Some(AddrState { addr, prefix, ..AddrState::default() })
    }

    fn two(a: [u8; 4], b: [u8; 4]) -> RouteMap {
        RouteMap {
            own: [state(a, 24), state(b, 24)],
            attached: [true, true],
            routes: Routes { up: [true, true], default: Some(A) },
        }
    }

    #[test]
    fn the_nearer_interface_beats_the_default() {
        let map = two([10, 1, 0, 5], [10, 2, 0, 5]);
        assert_eq!(map.target([10, 1, 0, 9]), Which::Nic(A));
        assert_eq!(map.target([10, 2, 0, 9]), Which::Nic(B));
        assert_eq!(map.target([192, 0, 2, 1]), Which::Nic(A));
        assert_eq!(map.target([10, 2, 0, 5]), Which::Lo, "every own address is the hairpin");
        assert_eq!(map.target([127, 0, 0, 9]), Which::Lo);
    }

    #[test]
    fn one_subnet_behind_both_takes_the_default() {
        let mut map = two([10, 1, 0, 5], [10, 1, 0, 6]);
        assert_eq!(map.target([10, 1, 0, 9]), Which::Nic(A));
        map.routes.default = Some(B);
        assert_eq!(map.target([10, 1, 0, 9]), Which::Nic(B));
    }

    #[test]
    fn a_network_behind_a_link_that_is_down_takes_the_default() {
        let mut map = two([10, 1, 0, 5], [10, 2, 0, 5]);
        map.routes = Routes { up: [false, true], default: Some(B) };
        assert_eq!(map.target([10, 1, 0, 9]), Which::Nic(B));
    }

    #[test]
    fn without_a_default_the_addressed_nic_waits_for_its_link() {
        let mut map = two([10, 1, 0, 5], [0; 4]);
        map.own[1] = None;
        map.routes = Routes::default();
        assert_eq!(map.target([192, 0, 2, 1]), Which::Nic(A));
        map.own = [None, None];
        map.attached = [false, true];
        assert_eq!(map.target([192, 0, 2, 1]), Which::Nic(B), "the one with a device");
        assert_eq!(RouteMap::default().target([192, 0, 2, 1]), Which::Nic(A));
    }

    #[test]
    fn test_reject_a_source_the_interface_does_not_own() {
        let map = two([10, 1, 0, 5], [10, 2, 0, 5]);
        assert!(map.may_send(Which::Nic(A), [0; 4]));
        assert!(map.may_send(Which::Nic(A), [10, 1, 0, 5]));
        assert!(!map.may_send(Which::Nic(B), [10, 1, 0, 5]));
        assert!(!map.may_send(Which::Nic(A), [10, 1, 0, 6]), "an address nobody holds");
    }

    #[test]
    fn a_prefix_of_zero_and_of_32_bits() {
        assert_eq!((mask(0), mask(32), mask(24)), (0, u32::MAX, 0xFFFF_FF00));
    }
}
