// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Typed capability routing table — the single source of truth for IPC routes
//! between services. Replaces the hardcoded match blocks previously in `os_payload.rs`.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: Unit tests in this module
//! ADR: docs/adr/0017-service-architecture.md
//!
//! PUBLIC API:
//!   - ServiceId: newtype identifier for a service (u8 discriminant)
//!   - CapSlot: typed capability slot with rights mask
//!   - RouteTable: central routing table with add/lookup/iter
//!
//! SECURITY INVARIANTS:
//!   - CapSlot rights are immutable after construction
//!   - Routes are scoped: a service can only see routes from itself
//!   - No raw u32 slot leakage outside this module
//!
//! ERROR CONDITIONS:
//!   - Unknown service name → RouteError::UnknownService
//!   - Route not found → RouteError::RouteNotFound

extern crate alloc;

use alloc::vec::Vec;
use nexus_abi::Rights;

/// Re-exported from the host-testable declarative topology (RFC-0066).
pub use crate::service_topology::{ServiceId, REQUIRED_ROUTES};

/// A typed capability slot with associated rights.
#[must_use = "capability slots must be explicitly used or closed"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapSlot {
    /// Raw slot number in the capability table.
    pub slot: u32,
    /// Rights mask for this capability handle.
    pub rights: Rights,
}

impl CapSlot {
    /// Create a new capability slot descriptor.
    pub const fn new(slot: u32, rights: Rights) -> Self {
        Self { slot, rights }
    }
}

/// A route from a requester to a target service.
#[must_use = "route lookups must be handled explicitly"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceRoute {
    /// Slot the requester uses to send to the target.
    pub send: CapSlot,
    /// Slot the requester uses to receive from the target.
    pub recv: CapSlot,
}

/// Errors produced by route table operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// The service name is not recognised.
    UnknownService,
    /// No route exists for the requested (from, to) pair.
    RouteNotFound,
    /// A route with the same (from, to) already exists.
    DuplicateRoute,
    /// ADR-0057: the target is registered but currently dead (marked stale
    /// by the supervision sweep); its recorded slots would dangle. Cleared
    /// when the restarted instance is re-provisioned.
    TargetStale,
    /// The target is dead and nothing brings it back this boot: no restart policy, a crash loop
    /// (RFC-0087 `blocked`), or a respawn that failed. An ask is answered, never held.
    TargetGone,
}

/// A dead service, as the supervisor sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Down {
    ComesBack,
    GivenUp,
}

/// Central routing table — maps (requester, target) → ServiceRoute.
///
/// This is populated by init-lite during service wiring and queried by
/// the routing responder at runtime. Every route is scoped to the requester
/// so a service only sees routes it was explicitly granted.
#[derive(Default)]
pub struct RouteTable {
    routes: Vec<RouteEntry>,
    /// ADR-0057: services currently DEAD (marked by the supervision sweep,
    /// cleared on re-provisioning). Routes to them resolve to `TargetStale` or `TargetGone`
    /// instead of handing out slots that would dangle on a corpse.
    down: Vec<(ServiceId, Down)>,
}

/// Internal route storage entry.
struct RouteEntry {
    from: ServiceId,
    to: ServiceId,
    route: ServiceRoute,
}

impl RouteTable {
    /// Create an empty routing table with space for 64 routes.
    pub fn new() -> Self {
        Self { routes: Vec::with_capacity(64), down: Vec::new() }
    }

    /// ADR-0057: `id` is dead and its restart is scheduled — resolves answer `TargetStale` (the
    /// ask is held) until [`RouteTable::clear_stale`].
    pub fn mark_stale(&mut self, id: ServiceId) {
        self.mark(id, Down::ComesBack);
    }

    /// `id` is dead for this boot — resolves answer `TargetGone` (wire `STATUS_STALE`, at once).
    pub fn mark_gone(&mut self, id: ServiceId) {
        self.mark(id, Down::GivenUp);
    }

    /// ADR-0057: the restarted instance is re-provisioned — resolves flow again.
    pub fn clear_stale(&mut self, id: ServiceId) {
        self.down.retain(|(down, _)| *down != id);
    }

    /// `true` while `id` is dead and comes back: the one state an ask waits for.
    pub fn is_stale(&self, id: ServiceId) -> bool {
        self.down(id) == Some(Down::ComesBack)
    }

    fn mark(&mut self, id: ServiceId, state: Down) {
        self.clear_stale(id);
        self.down.push((id, state));
    }

    fn down(&self, id: ServiceId) -> Option<Down> {
        self.down.iter().find(|(down, _)| *down == id).map(|(_, state)| *state)
    }

    /// Add a route from `from` to `to`. Overwrites if already present.
    pub fn add_route(&mut self, from: ServiceId, to: ServiceId, send: CapSlot, recv: CapSlot) {
        // Remove any existing entry for this pair.
        self.routes.retain(|e| !(e.from == from && e.to == to));
        self.routes.push(RouteEntry { from, to, route: ServiceRoute { send, recv } });
    }

    /// Look up the route for `from` → `to`.
    pub fn lookup(&self, from: ServiceId, to: ServiceId) -> Option<ServiceRoute> {
        self.routes.iter().find(|e| e.from == from && e.to == to).map(|e| e.route)
    }

    /// Look up a route using raw byte names (for the routing responder).
    pub fn lookup_by_name(
        &self,
        from_name: &[u8],
        to_name: &[u8],
    ) -> Result<ServiceRoute, RouteError> {
        let from = ServiceId::from_name(from_name).ok_or(RouteError::UnknownService)?;
        let to = ServiceId::from_name(to_name).ok_or(RouteError::UnknownService)?;
        let route = self.lookup(from, to).ok_or(RouteError::RouteNotFound)?;
        // Stale check AFTER the route check: "you have no route" and "your
        // target is down" are different answers (ADR-0054 discipline).
        match self.down(to) {
            Some(Down::ComesBack) => Err(RouteError::TargetStale),
            Some(Down::GivenUp) => Err(RouteError::TargetGone),
            None => Ok(route),
        }
    }

    /// Iterate all routes from a given service.
    pub fn routes_from(
        &self,
        from: ServiceId,
    ) -> impl Iterator<Item = (ServiceId, ServiceRoute)> + '_ {
        self.routes.iter().filter(move |e| e.from == from).map(|e| (e.to, e.route))
    }

    /// Returns the number of routes in the table.
    pub fn len(&self) -> usize {
        self.routes.len()
    }

    /// Returns true if the table has no routes.
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_id_roundtrip() {
        for id in &[ServiceId::Vfsd, ServiceId::Windowd, ServiceId::Gpud, ServiceId::Samgrd] {
            let name = id.name();
            let parsed = ServiceId::from_name(name.as_bytes());
            assert_eq!(parsed, Some(*id), "roundtrip failed for {name}");
        }
    }

    #[test]
    fn unknown_service_returns_none() {
        assert_eq!(ServiceId::from_name(b"nonexistent"), None);
    }

    #[test]
    fn add_and_lookup_route() {
        let mut table = RouteTable::new();
        let send = CapSlot::new(0x30, Rights::SEND);
        let recv = CapSlot::new(0x31, Rights::RECV);

        table.add_route(ServiceId::Gpud, ServiceId::Windowd, send, recv);

        let route = table.lookup(ServiceId::Gpud, ServiceId::Windowd);
        assert!(route.is_some());
        assert_eq!(route.unwrap().send.slot, 0x30);
        assert_eq!(route.unwrap().recv.slot, 0x31);
    }

    #[test]
    fn lookup_missing_route_returns_none() {
        let table = RouteTable::new();
        assert!(table.lookup(ServiceId::Gpud, ServiceId::Gpud).is_none());
    }

    #[test]
    fn lookup_by_name() {
        let mut table = RouteTable::new();
        table.add_route(
            ServiceId::Gpud,
            ServiceId::Windowd,
            CapSlot::new(0x30, Rights::SEND),
            CapSlot::new(0x31, Rights::RECV),
        );

        let route = table.lookup_by_name(b"gpud", b"windowd").expect("route should exist");
        assert_eq!(route.send.slot, 0x30);
        assert_eq!(route.recv.slot, 0x31);
    }

    /// ADR-0057: a dead target answers `TargetStale` (distinct from
    /// RouteNotFound — "you have no route" vs "your target is down"), and
    /// clearing the mark restores the route unchanged.
    #[test]
    fn stale_target_is_a_distinct_answer_and_recovers() {
        let mut table = RouteTable::new();
        table.add_route(
            ServiceId::Gpud,
            ServiceId::Windowd,
            CapSlot::new(0x30, Rights::SEND),
            CapSlot::new(0x31, Rights::RECV),
        );
        table.mark_stale(ServiceId::Windowd);
        assert!(matches!(table.lookup_by_name(b"gpud", b"windowd"), Err(RouteError::TargetStale)));
        // No route at all stays RouteNotFound, stale or not.
        assert!(matches!(table.lookup_by_name(b"gpud", b"vfsd"), Err(RouteError::RouteNotFound)));
        // Idempotent mark, then recovery.
        table.mark_stale(ServiceId::Windowd);
        table.clear_stale(ServiceId::Windowd);
        let route = table.lookup_by_name(b"gpud", b"windowd").expect("route restored");
        assert_eq!(route.send.slot, 0x30);
    }

    /// A service given up is no longer waited for: whoever asked while its restart was still
    /// scheduled is answered too (board, 2026-12-25: the harness waited for good on a driver
    /// that had crashed five times).
    #[test]
    fn test_reject_holding_an_ask_for_a_service_given_up() {
        use crate::route_park::{ParkedRoute, RoutePark};
        let (from, to) = (ServiceId::SelftestClient, ServiceId::Pinched);
        let mut table = RouteTable::new();
        let (send, recv) = (CapSlot::new(0x30, Rights::SEND), CapSlot::new(0x31, Rights::RECV));
        table.add_route(from, to, send, recv);
        let mut park = RoutePark::new();
        let ask = ParkedRoute { chan: 1, target: to, nonce: 7 };
        let mut out = [ParkedRoute { chan: 0, target: from, nonce: 0 }; 2];

        table.mark_stale(to);
        park.park(ask).unwrap();
        assert_eq!(park.take_resolved(|id| !table.is_stale(id), &mut out), 0);
        table.mark_gone(to);
        assert_eq!(park.take_resolved(|id| !table.is_stale(id), &mut out), 1);
        assert_eq!(out[0], ask);
        let gone = table.lookup_by_name(b"selftest-client", b"pinched");
        assert!(matches!(gone, Err(RouteError::TargetGone)));
    }

    #[test]
    fn overwrite_route() {
        let mut table = RouteTable::new();
        table.add_route(
            ServiceId::Gpud,
            ServiceId::Windowd,
            CapSlot::new(0x30, Rights::SEND),
            CapSlot::new(0x31, Rights::RECV),
        );
        table.add_route(
            ServiceId::Gpud,
            ServiceId::Windowd,
            CapSlot::new(0x40, Rights::SEND),
            CapSlot::new(0x41, Rights::RECV),
        );

        let route = table.lookup(ServiceId::Gpud, ServiceId::Windowd).expect("route should exist");
        assert_eq!(route.send.slot, 0x40);
    }

    #[test]
    fn routes_from_scoped() {
        let mut table = RouteTable::new();
        table.add_route(
            ServiceId::Gpud,
            ServiceId::Windowd,
            CapSlot::new(0x30, Rights::SEND),
            CapSlot::new(0x31, Rights::RECV),
        );
        table.add_route(
            ServiceId::Windowd,
            ServiceId::Gpud,
            CapSlot::new(0x40, Rights::SEND),
            CapSlot::new(0x41, Rights::RECV),
        );

        let from_gpud: Vec<_> = table.routes_from(ServiceId::Gpud).collect();
        assert_eq!(from_gpud.len(), 1);
        assert_eq!(from_gpud[0].0, ServiceId::Windowd);
    }
}
