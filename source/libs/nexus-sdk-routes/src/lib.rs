// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The SSOT for **declarative, cap-gated per-app service routing**.
//! An app's manifest declares `caps = […]`; the routing is DERIVED from this
//! table, not hand-wired per app. One entry ties together the three things
//! that otherwise drift apart:
//!   - the DSL service namespace (`svc.<name>.method`, from
//!     `tools/nexus-idl/schemas/dsl_services.capnp`),
//!   - the backing OS service the route resolves to (the responder name),
//!   - and the manifest permission (`nexus.permission.*`) that grants it.
//!
//! Both ends read THIS table: the launch authority (abilitymgr) provisions
//! exactly the routes whose permission the app was granted; the app-host
//! runtime maps `svc.<name>` → the fixed child slot the route landed in. Add a
//! service = one row here — no per-app code, no per-service special-casing.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0080C — declarative app-child service routing)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: consistency guard below.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

/// One `svc.<name>` → OS route + permission + child-slot binding.
#[derive(Clone, Copy, Debug)]
pub struct ServiceRoute {
    /// DSL service namespace: `svc.<svc>.method` (matches `dsl_services.capnp`).
    pub svc: &'static str,
    /// The OS service the route resolves to (the responder route name).
    pub route: &'static str,
    /// The manifest permission that grants this route (fail-closed): an app
    /// only receives the route if it declared — and was granted — this cap.
    pub permission: &'static str,
    /// The FIXED child cap slot receiving the SEND half of this route. Fixed
    /// (not packed by grant order) so the app-host contract is stable
    /// regardless of which subset of routes an app was granted; an ungranted
    /// slot is simply empty and the runtime presence-probes it.
    pub child_slot: u32,
    /// The child's endpoint pairs somebody PUSHES on behind this route (ADR-0111): execd mints
    /// each only for an app that was granted the route, both halves to the child. The app-host owns
    /// them — what arrives there arrives nowhere else, never on the shared `svc.*` reply inbox. The
    /// first is the service's own; a further one is for a peer the service introduces and no table
    /// can name. Empty = a request/reply route.
    pub events: &'static [nexus_service_topology::SlotPair],
}

/// The child's shared reply inbox (RECV) — every service reply lands here;
/// requests carry a moved SEND clone of it so the service answers this slot.
pub const CHILD_REPLY_RECV_SLOT: u32 = nexus_service_topology::slots::app_child::REPLY.recv;
/// The SEND half of the reply inbox (the child clones + moves it per request).
pub const CHILD_REPLY_SEND_SLOT: u32 = nexus_service_topology::slots::app_child::REPLY.send;
/// First per-service SEND slot; `ServiceRoute::child_slot` values start here.
/// (Child slots 5/6 = windowd, 7 = payload, 8 = events are already taken.)
pub const CHILD_SVC_SLOT_BASE: u32 = nexus_service_topology::slots::app_child::SVC_BASE;

/// The curated routing table (SSOT). Add a service by adding a row.
pub const SERVICE_ROUTES: &[ServiceRoute] = &[
    ServiceRoute {
        svc: "bundlemgr",
        route: "bundlemgrd",
        permission: "nexus.permission.ENUMERATE",
        child_slot: 11,
        events: &[],
    },
    ServiceRoute {
        svc: "ability",
        route: "abilitymgr",
        permission: "nexus.permission.LAUNCH",
        child_slot: 12,
        events: &[],
    },
    ServiceRoute {
        svc: "session",
        route: "sessiond",
        permission: "nexus.permission.SESSION",
        child_slot: 13,
        events: &[],
    },
    // Slot 14 is the app-host's EVENTS_SEND_CLONE_SLOT — routes skip it.
    ServiceRoute {
        svc: "settings",
        route: "settingsd",
        permission: "nexus.permission.SETTINGS",
        child_slot: 15,
        events: &[],
    },
    // File surface (RFC-0073): routed directly to vfsd — per-app mediation is
    // vfsd's namespace layer (RFC-0042). FILES is ceiling-gated to the
    // `filemanager` bundle type at pack time (nxb-pack).
    ServiceRoute {
        svc: "files",
        route: "vfsd",
        permission: "nexus.permission.FILES",
        child_slot: 16,
        events: &[],
    },
    // Wall-clock reads (RFC-0076): the app-host queries `timed`'s
    // OP_GET_WALLTIME to drive the minute clock tick; DSL-facing `svc.time.*`
    // methods land with a later slice (route provisioned now, host-driven).
    ServiceRoute {
        svc: "time",
        route: "timed",
        permission: "nexus.permission.TIME",
        child_slot: 17,
        events: &[],
    },
    // OSK key injection (RFC-0075 Phase 2): the route resolves imed's
    // DEDICATED osk endpoint (`imed-osk`, not the main endpoint) —
    // possession of the SEND cap IS the injection authorization. IME is
    // ceiling-gated to the `ime` bundle type at pack time (nxb-pack).
    ServiceRoute {
        svc: "ime",
        route: "imed-osk",
        permission: "nexus.permission.IME",
        child_slot: 18,
        events: &[],
    },
    // OTA status/actions (RFC-0089 §8, TASK-0140): routed to `updated` —
    // reads (status/feed/check) are open, mutating ops are gated INSIDE
    // updated on the policyd `updates.manage` grant (deny-by-default;
    // holding this route is deliberately NOT mutation authority). UPDATES
    // is ceiling-gated to the `settings` bundle type at pack time.
    // Child slot 22, not 19: 19 is the shared glyph atlas (`app_child::ATLAS_VMO`) and
    // 20/21 the timer pair — the grant into 19 failed on every boot
    // (`execd: FAIL app route grant svc=updates`, found 2026-10-07 by TASK-0067);
    // `test_reject_child_slot_collision` now checks every fixed child slot.
    ServiceRoute {
        svc: "updates",
        route: "updated",
        permission: "nexus.permission.UPDATES",
        child_slot: 22,
        events: &[],
    },
    // Clipboard (TASK-0067, RFC-0094): text items in a bounded history. Holding the route
    // is the WRITE capability; reads are gated INSIDE clipboardd by the focus truth windowd
    // pushes (the focused window pastes; the shell and the keyboard browse the history).
    ServiceRoute {
        svc: "clipboard",
        route: "clipboardd",
        permission: "nexus.permission.CLIPBOARD",
        child_slot: 23,
        events: &[],
    },
    // Screen capture (TASK-0068, RFC-0095): freeze, crop, save to the Pictures folder. The route
    // IS the capability — SCREENCAP is ceiling-gated to the `shell` and `settings` bundle types
    // at pack time (nxb-pack), so no app can read the screen.
    ServiceRoute {
        svc: "state",
        // TASK-0333 6e-1 (RFC-0100 §6, ADR-0086): the app's own durable record — statefsd keeps
        // the `@persist` snapshot under `/state/app/@self/…`, the sender's kernel identity names
        // the owner. The grant comes from `restorable = true` in the manifest (bundlemgrd
        // derives it), never from `caps`.
        route: "statefsd",
        permission: "nexus.permission.STATE",
        child_slot: 25,
        events: &[],
    },
    ServiceRoute {
        svc: "screencap",
        route: "screencapd",
        permission: "nexus.permission.SCREENCAP",
        child_slot: 24,
        events: &[],
    },
    // The network's level (TASK-0139, ADR-0111, RFC-0105 amendment 2026-12-17): the app-host
    // holds ONE stack session on the first pair and dispatches `NetEvent::Changed` to an app
    // that declares it. No `svc.net.*` method exists — the route carries the session only. The
    // level names the MAC and asks no policy, so NETWORK is ceiling-gated to the `settings` and
    // `shell` bundle types at pack time (nxb-pack). The second pair is the driver's of the machine's
    // radio, which the stack introduces (RFC-0136): `WlanEvent::RadioChanged`.
    ServiceRoute {
        svc: "net",
        route: "netstackd",
        permission: "nexus.permission.NETWORK",
        child_slot: 29,
        events: &[
            nexus_service_topology::slots::app_child::NET,
            nexus_service_topology::slots::app_child::RADIO,
        ],
    },
    // The network's status alone (TASK-0139 P3, RFC-0105 amendment 2026-12-28): the same route
    // and the stack's pair, in the `net` row's own child slots — the app-host probes one place
    // whichever right the app holds — and NOT the radio's pair: the process that takes the
    // password never reaches the radio. What its holder may do is the stack's decision at
    // `OPEN` (policyd: `net.status` → a session that hears link, addressed and medium).
    // NETWORK_STATUS is ceiling-gated to the `greeter` bundle type at pack time, NETWORK to
    // two others: no bundle holds both, so the shared slots are granted once. The name shares
    // no prefix with `net`: execd's `… granted svc=net` line stays the NETWORK holder's alone.
    ServiceRoute {
        svc: "ifstatus",
        route: "netstackd",
        permission: "nexus.permission.NETWORK_STATUS",
        child_slot: 29,
        events: &[nexus_service_topology::slots::app_child::NET],
    },
    // The vault (RFC-0138): a typed password goes from the app's process to keystored and nowhere
    // else. What a holder may ask is gated INSIDE keystored, per op (`vault.prove`, `vault.list`,
    // …); VAULT is ceiling-gated to the `greeter` and `settings` bundle types at pack time.
    ServiceRoute {
        svc: "vault",
        route: "keystored",
        permission: "nexus.permission.VAULT",
        child_slot: 34,
        events: &[],
    },
];

/// The route for a DSL service namespace, if the platform backs it.
#[must_use]
pub fn route_for_svc(svc: &str) -> Option<&'static ServiceRoute> {
    SERVICE_ROUTES.iter().find(|r| r.svc == svc)
}

/// The route granted by a manifest permission, if any.
#[must_use]
pub fn route_for_permission(permission: &str) -> Option<&'static ServiceRoute> {
    SERVICE_ROUTES.iter().find(|r| r.permission == permission)
}

/// The ONE pair of rows that may share child slots: the status-only right to the network sits
/// in the full right's slots, with the stack's pair and without the radio's. Pack time keeps
/// the two permissions on different bundle types (nxb-pack's ceilings), so a child is granted
/// those slots once.
#[cfg(test)]
fn narrows(narrow: &ServiceRoute, wide: &ServiceRoute) -> bool {
    (narrow.permission, wide.permission)
        == ("nexus.permission.NETWORK_STATUS", "nexus.permission.NETWORK")
        && narrow.route == wide.route
        && narrow.child_slot == wide.child_slot
        && narrow.events.len() < wide.events.len()
        && narrow.events.iter().zip(wide.events).all(|(n, w)| n == w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_internally_consistent() {
        for r in SERVICE_ROUTES {
            assert!(!r.svc.is_empty() && !r.route.is_empty());
            assert!(
                r.permission.starts_with("nexus.permission."),
                "route permission must be a platform permission: {}",
                r.permission
            );
            assert!(r.child_slot >= CHILD_SVC_SLOT_BASE, "service slot below base: {}", r.svc);
        }
        // No two routes may collide on svc name, permission, or child slot — a narrower right
        // to the same service excepted (`narrows`).
        for (i, a) in SERVICE_ROUTES.iter().enumerate() {
            for b in &SERVICE_ROUTES[i + 1..] {
                assert_ne!(a.svc, b.svc, "duplicate svc {}", a.svc);
                assert_ne!(a.permission, b.permission, "duplicate permission {}", a.permission);
                assert!(
                    a.child_slot != b.child_slot || narrows(b, a),
                    "slot collision at {}",
                    a.child_slot
                );
            }
        }
        // Reply-inbox slots must not collide with a service slot.
        for r in SERVICE_ROUTES {
            assert_ne!(r.child_slot, CHILD_REPLY_RECV_SLOT);
            assert_ne!(r.child_slot, CHILD_REPLY_SEND_SLOT);
        }
    }

    #[test]
    fn lookups_resolve_both_directions() {
        let r = route_for_svc("bundlemgr").expect("bundlemgr routed");
        assert_eq!(r.route, "bundlemgrd");
        assert_eq!(r.permission, "nexus.permission.ENUMERATE");
        assert_eq!(route_for_permission("nexus.permission.SESSION").unwrap().svc, "session");
        assert!(route_for_svc("library").is_none(), "example svc has no OS route");
    }
}

#[cfg(test)]
mod topology_agreement {
    use super::*;
    use nexus_service_topology::ServiceId;

    /// TASK-0324 P4 (RFC-0093 §4): the app-child view and the service topology are ONE truth.
    /// A `svc.*` row whose backing route is not a declared service is a route that init can
    /// never provision — today a silent "app has no such service", caught here at declaration
    /// level instead.
    #[test]
    fn test_reject_sdk_routes_diverge_from_topology() {
        for row in SERVICE_ROUTES {
            assert!(
                ServiceId::from_name(row.route.as_bytes()).is_some(),
                "svc.{} routes to '{}', which is not a service in nexus-service-topology",
                row.svc,
                row.route
            );
        }
    }

    /// Child slots are a per-app space: fixed, unique, and never colliding with the
    /// reserved windowd/payload/events/atlas/timer slots or the shared reply inbox —
    /// EVERY fixed `app_child` slot, not only the reply pair (the updates route sat on the
    /// atlas slot until 2026-10-07 because this list named two of them).
    #[test]
    fn test_reject_child_slot_collision() {
        use nexus_service_topology::slots::app_child;
        let reserved = [
            CHILD_REPLY_RECV_SLOT,
            CHILD_REPLY_SEND_SLOT,
            app_child::WINDOWD.send,
            app_child::WINDOWD.recv,
            app_child::PAYLOAD_VMO,
            app_child::EVENTS_RECV,
            app_child::EVENTS_SEND,
            app_child::ATLAS_VMO,
            app_child::TIMER_RECV,
            app_child::TIMER_SEND,
            app_child::PINCHED,
            app_child::JOBS.send,
            app_child::JOBS.recv,
        ];
        // A row that narrows another claims no slot of its own: its slots are that row's.
        let own = || {
            SERVICE_ROUTES
                .iter()
                .filter(|row| !SERVICE_ROUTES.iter().any(|wide| narrows(row, wide)))
        };
        assert_eq!(own().count() + 1, SERVICE_ROUTES.len(), "one narrowing row, the network's");
        let mut seen: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
        for row in own() {
            assert!(
                row.child_slot >= CHILD_SVC_SLOT_BASE,
                "svc.{} uses child slot {} below the service base",
                row.svc,
                row.child_slot
            );
            assert!(
                !reserved.contains(&row.child_slot),
                "svc.{} collides with a fixed app-child slot ({})",
                row.svc,
                row.child_slot
            );
            assert!(!seen.contains(&row.child_slot), "child slot {} claimed twice", row.child_slot);
            seen.push(row.child_slot);
        }
        // An events pair is two more fixed child slots: neither reserved, nor a route's, nor
        // another pair's.
        for row in own() {
            for slot in row.events.iter().flat_map(|pair| [pair.send, pair.recv]) {
                assert!(
                    slot >= CHILD_SVC_SLOT_BASE && !reserved.contains(&slot),
                    "svc.{}'s events pair collides with a fixed app-child slot ({slot})",
                    row.svc
                );
                assert!(!seen.contains(&slot), "child slot {slot} claimed twice (events pair)");
                seen.push(slot);
            }
        }
    }

    /// The one pushing service today is the network stack: the stack's pair, then the radio's
    /// driver's — and the status-only right, which gets the stack's pair alone.
    #[test]
    fn the_network_route_names_its_events_pairs() {
        use nexus_service_topology::slots::app_child;
        let net = route_for_permission("nexus.permission.NETWORK").expect("the net row");
        assert_eq!((net.svc, net.route), ("net", "netstackd"));
        assert_eq!(net.events, [app_child::NET, app_child::RADIO]);
        assert_eq!(SERVICE_ROUTES.iter().filter(|r| !r.events.is_empty()).count(), 2);
        // The app-host looks the route up by `net`, whichever right the app holds.
        assert_eq!(route_for_svc("net").map(|r| r.permission), Some(net.permission));
    }

    /// The process that takes the password reaches the stack and never the radio: the status
    /// row has the stack's pair in the `net` row's slots and no other.
    #[test]
    fn test_reject_status_row_reaches_the_radio() {
        use nexus_service_topology::slots::app_child;
        let net = route_for_permission("nexus.permission.NETWORK").expect("the net row");
        let status =
            route_for_permission("nexus.permission.NETWORK_STATUS").expect("the status row");
        assert_eq!((status.route, status.child_slot), (net.route, net.child_slot));
        assert_eq!(status.events, [app_child::NET]);
        assert!(!status.events.contains(&app_child::RADIO));
        assert!(narrows(status, net) && !narrows(net, status));
        // Its name is no prefix-relative of `net`: a console line about one is not the other's.
        assert!(!status.svc.starts_with(net.svc) && !net.svc.starts_with(status.svc));
        // No other two rows may share a slot.
        let pairs = SERVICE_ROUTES.iter().flat_map(|a| SERVICE_ROUTES.iter().map(move |b| (a, b)));
        assert_eq!(pairs.filter(|(a, b)| narrows(a, b)).count(), 1);
    }
}
