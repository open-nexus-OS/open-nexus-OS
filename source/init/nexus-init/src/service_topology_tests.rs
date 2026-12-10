// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Host tests of the declarative service topology SSOT (split out
//! of `service_topology.rs` for the module-size ratchet): affinity masks,
//! spec lookup, name round-trips, REQUIRED_ROUTES ↔ SERVICE_SPECS
//! consistency, reply-inbox rules, policy `ipc.core` coverage.
//! OWNERS: @runtime
//! STATUS: Experimental

#[test]
fn placement_ssot_roles_are_sane() {
    use nexus_sched::{CpuSet, Placement};
    // Soft-RT chain on the display CPU, a background service off it.
    for d in ["gpud", "windowd", "inputd", "hidrawd", "touchd"] {
        assert_eq!(super::placement_for(d), Placement::Display, "{d}");
    }
    assert_eq!(super::placement_for("logd"), Placement::Background);
    // No service gets an empty set on any machine — one CPU, two, or the board's eight with
    // one lost at bring-up — and every set is one the kernel admits.
    for online in [CpuSet::first(1), CpuSet::first(2), CpuSet::from_bits(0xbf)] {
        for s in super::ServiceId::ALL {
            let set = super::placement_for(s.name()).set(online);
            assert!(set.admit(online, online).is_ok(), "{} on {online:?}", s.name());
        }
    }
}

#[test]
fn the_soft_realtime_chain_is_one_list_for_placement_and_class() {
    // ADR-0096: the services init raises to Interactive are exactly the ones it pins to the
    // soft-realtime hart (ADR-0049); an app or a background service is never one of them.
    for d in ["gpud", "windowd", "inputd", "hidrawd", "xhcid", "touchd", "imed"] {
        assert!(super::soft_realtime(d), "{d}");
        assert_eq!(super::placement_for(d), nexus_sched::Placement::Display, "{d}");
    }
    for s in ["logd", "policyd", "execd", "app-host", "launcher", "nexus-init", "selftest-client"] {
        assert!(!super::soft_realtime(s), "{s}");
    }
}

/// The chain's rows that hold time: `(name, reservation)`.
fn holders() -> impl Iterator<Item = (&'static str, super::Reservation)> {
    super::CHAIN.iter().filter_map(|&(name, time)| time.map(|r| (name, r)))
}

/// TASK-0365 P1: the class and the time come from ONE table — every row is of the chain
/// (placed on the display CPU, raised to `Interactive`), and a row's reservation is what
/// `reservation_for` hands init, under the row init keeps its right at.
#[test]
fn the_chain_is_one_table_for_the_class_and_the_right() {
    for (row, &(name, time)) in super::CHAIN.iter().enumerate() {
        assert!(super::soft_realtime(name), "{name}");
        assert_eq!(super::reservation_for(name), time.map(|r| (row, r)), "{name}");
        assert_eq!(super::CHAIN.iter().filter(|(n, _)| *n == name).count(), 1, "{name} once");
    }
    assert_eq!(holders().map(|(_, r)| r.share_ppm).sum::<u32>(), super::display_time_ppm());
}

#[test]
fn the_display_chains_time_is_admitted_on_one_cpu_within_the_contracts_bounds() {
    use nexus_sched::time_right::{
        TimeRights, BUDGET_MIN_NS, PERIOD_MAX_NS, PERIOD_MIN_NS, SHARE_MIN_PPM,
    };
    // The kernel's capacity of a CPU (four fifths: the fair class keeps the rest).
    const CAPACITY_PPM: u32 = 800_000;
    assert!(super::display_time_ppm() <= CAPACITY_PPM, "the chain shares one CPU");
    for (name, r) in holders() {
        assert!(r.share_ppm >= SHARE_MIN_PPM, "{name}");
        assert!((PERIOD_MIN_NS..=PERIOD_MAX_NS).contains(&r.period_ns), "{name}");
        assert!(u64::from(r.share_ppm) * r.period_ns / 1_000_000 >= BUDGET_MIN_NS, "{name}");
    }
    // The contract admits them as init hands them down: one right for the chain, from it one
    // right per service, bound whole on the one CPU the chain is placed on — nothing is left
    // over, on a machine of one CPU as on one of eight.
    for cpus in [1usize, 2, 8] {
        let mut rights = TimeRights::<16, 8, 8>::EMPTY;
        rights.reset(cpus, CAPACITY_PPM);
        let chain = rights.derive(rights.root(), super::display_time_ppm(), 0).expect("the chain");
        for (name, r) in holders() {
            let own = rights.derive(chain, r.share_ppm, 0).expect(name);
            assert!(rights.bind(own, r.share_ppm, r.period_ns, 0, 0).is_ok(), "{name}");
            assert_eq!(rights.held(own), Some((r.share_ppm, 0)), "{name}");
        }
        assert_eq!(rights.held(chain), Some((super::display_time_ppm(), 0)));
        assert!(rights.audit(0));
    }
}

/// TASK-0365 P4: the supervision path's time is a right of its own beside the chain's — init
/// binds it to itself, on the one CPU of the smallest machine too, within the contract's
/// bounds; its boot proof binds the same share in the shortest period, which is a budget the
/// contract still admits.
#[test]
fn the_supervision_right_is_admitted_beside_the_chain_on_one_cpu() {
    use nexus_sched::time_right::{TimeRights, BUDGET_MIN_NS, PERIOD_MIN_NS};
    const CAPACITY_PPM: u32 = 800_000;
    let s = super::SUPERVISION;
    assert!(u64::from(s.share_ppm) * PERIOD_MIN_NS / 1_000_000 >= BUDGET_MIN_NS, "the probe");
    for cpus in [1usize, 2, 8] {
        let mut rights = TimeRights::<16, 8, 8>::EMPTY;
        rights.reset(cpus, CAPACITY_PPM);
        let root = rights.root();
        let chain = rights.derive(root, super::display_time_ppm(), 0).expect("the chain");
        for (name, r) in holders() {
            let own = rights.derive(chain, r.share_ppm, 0).expect(name);
            assert!(rights.bind(own, r.share_ppm, r.period_ns, 0, 0).is_ok(), "{name}");
        }
        let supervision = rights.derive(root, s.share_ppm, 0).expect("the supervision right");
        assert!(rights.bind(supervision, s.share_ppm, s.period_ns, 0, 0).is_ok(), "{cpus} cpus");
        // TASK-0375: the devices' right, the fourth from the root, its drivers bound on the
        // chain's CPU too — the worst case of one CPU.
        let devices = rights.derive(root, super::devices_time_ppm(), 0).expect("the devices");
        for &(name, r) in super::DEVICES {
            let own = rights.derive(devices, r.share_ppm, 0).expect(name);
            assert!(rights.bind(own, r.share_ppm, r.period_ns, 0, 0).is_ok(), "{name}");
        }
        let apps = super::apps_time_ppm(CAPACITY_PPM * cpus as u32);
        // init derives no apps' right below one grain (`hand_apps_right`): one CPU since TASK-0375.
        if apps > 0 {
            assert!(rights.derive(root, apps, super::APPS_GRAIN_PPM).is_ok(), "{cpus} cpus: apps");
        }
        // Every ppm of the root is held exactly once: by one of the four rights or by the root.
        let (total, delegated) = (CAPACITY_PPM * cpus as u32, super::reserved_time_ppm() + apps);
        assert_eq!(rights.held(root), Some((total, total - delegated)), "{cpus} cpus");
        assert!(rights.audit(0));
    }
}

/// TASK-0375 (RFC-0105 "Time"): the devices' table is its own — a row is a driver outside the
/// display chain, named once, its reservation within the contract's bounds, and the devices'
/// right is the sum of its rows.
#[test]
fn the_devices_table_is_one_table_for_the_drivers_right() {
    use nexus_sched::time_right::{BUDGET_MIN_NS, PERIOD_MAX_NS, PERIOD_MIN_NS, SHARE_MIN_PPM};
    for (row, &(name, r)) in super::DEVICES.iter().enumerate() {
        assert_eq!(super::device_reservation_for(name), Some((row, r)), "{name}");
        assert_eq!(super::DEVICES.iter().filter(|(n, _)| *n == name).count(), 1, "{name} once");
        assert!(!super::soft_realtime(name), "{name} is not of the display chain");
        assert_eq!(super::reservation_for(name), None, "{name} holds no chain right");
        assert!(super::ServiceId::from_name(name.as_bytes()).is_some(), "{name} is a service");
        assert!(r.share_ppm >= SHARE_MIN_PPM, "{name}");
        assert!((PERIOD_MIN_NS..=PERIOD_MAX_NS).contains(&r.period_ns), "{name}");
        assert!(u64::from(r.share_ppm) * r.period_ns / 1_000_000 >= BUDGET_MIN_NS, "{name}");
    }
    let sum: u32 = super::DEVICES.iter().map(|(_, r)| r.share_ppm).sum();
    assert_eq!(sum, super::devices_time_ppm());
    let spoken = super::display_time_ppm() + super::SUPERVISION.share_ppm + sum;
    assert_eq!(super::reserved_time_ppm(), spoken);
}

/// D5 (TASK-0375): the four rights from the root, derived in every order the resumes can take
/// them (apps at the spawner's wave-1 resume, devices at the driver's wave-2 resume, chain at the
/// display drivers', supervision whenever the watch first asks), on machines of every size of a
/// pseudo-random walk: each derivation is admitted, the apps' right is never negative and never
/// derived from another right, and what the root still owns plus the four is exactly the root.
#[test]
fn every_share_of_the_root_is_held_exactly_once_in_any_derivation_order() {
    use nexus_sched::time_right::TimeRights;
    const CAPACITY_PPM: u32 = 800_000;
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = |bound: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % bound
    };
    for _ in 0..2_000 {
        let cpus = 1 + next(64) as usize;
        let total = CAPACITY_PPM * cpus as u32;
        let apps = super::apps_time_ppm(total);
        assert!(apps <= total.saturating_sub(super::reserved_time_ppm()), "{cpus} cpus");
        let mut rights = TimeRights::<16, 8, 64>::EMPTY;
        rights.reset(cpus, CAPACITY_PPM);
        let root = rights.root();
        let shares = [
            (super::display_time_ppm(), 0),
            (super::SUPERVISION.share_ppm, 0),
            (super::devices_time_ppm(), 0),
            (apps, super::APPS_GRAIN_PPM),
        ];
        let mut order = [0usize, 1, 2, 3];
        for i in (1..order.len()).rev() {
            order.swap(i, next(i as u64 + 1) as usize);
        }
        let mut delegated = 0;
        for k in order {
            let (share, grain) = shares[k];
            if share == 0 {
                continue; // the apps' right below one grain: init derives none
            }
            assert!(rights.derive(root, share, grain).is_ok(), "{cpus} cpus, right {k}");
            delegated += share;
        }
        assert_eq!(rights.held(root), Some((total, total - delegated)), "{cpus} cpus");
        assert!(rights.audit(0));
    }
}

/// The apps' right: a quarter of what the chain and the supervision path leave, in whole grains,
/// on every machine — and with the chain's right never more than the root holds. Its grain bounds the slots the
/// apps can fill, however they divide it, far below the kernel's 64.
#[test]
fn the_apps_right_scales_with_the_machine_and_fills_a_bounded_number_of_slots() {
    use nexus_sched::time_right::{TimeRightError, TimeRights};
    const CAPACITY_PPM: u32 = 800_000;
    for cpus in [1usize, 2, 4, 8, 64] {
        let root = CAPACITY_PPM * cpus as u32;
        let apps = super::apps_time_ppm(root);
        assert_eq!(apps % super::APPS_GRAIN_PPM, 0, "{cpus} cpus: whole grains");
        assert!(apps + super::reserved_time_ppm() <= root, "{cpus} cpus");
        // TASK-0375: with the devices' right, one CPU leaves less than a grain after the chain,
        // the supervision path and the devices — its apps run in the fair class (documented
        // degradation); from two CPUs on at least one app holds time.
        if cpus == 1 {
            assert_eq!(apps, 0, "one cpu: the apps run fair");
        } else {
            assert!(apps >= super::APPS_GRAIN_PPM, "{cpus} cpus: at least one app holds time");
        }
    }
    assert_eq!(super::apps_time_ppm(0), 0, "no root: no apps' right");
    let spoken_for = super::reserved_time_ppm();
    assert_eq!(super::apps_time_ppm(spoken_for + 100_000), 0, "less than a grain");
    // Eight CPUs, as init divides them: an app takes crumbs until the right is spent.
    let mut rights = TimeRights::<64, 64, 8>::new(CAPACITY_PPM);
    let apps = super::apps_time_ppm(8 * CAPACITY_PPM);
    let pool = rights.derive(rights.root(), apps, super::APPS_GRAIN_PPM).expect("the apps' right");
    let mut filled = 0;
    while rights.derive(pool, super::APPS_GRAIN_PPM, 0).is_ok() {
        filled += 1;
    }
    assert_eq!(filled, apps / super::APPS_GRAIN_PPM);
    assert!(filled < 32, "the apps fill {filled} slots at most");
    assert_eq!(rights.derive(pool, super::APPS_GRAIN_PPM - 1, 0), Err(TimeRightError::Share));
    assert!(rights.audit(0));
}

#[test]
fn test_reject_a_reservation_for_a_service_outside_the_display_chain() {
    for s in ["logd", "policyd", "execd", "app-host", "launcher", "nexus-init", "hidrawd"] {
        assert_eq!(super::reservation_for(s), None, "{s}");
    }
    // RFC-0105 "Time": the stack holds no device right — its calls run on the caller's loan.
    for s in ["netstackd", "ingressd", "dsoftbusd", "gpud", "inputd", "execd"] {
        assert_eq!(super::device_reservation_for(s), None, "{s}");
    }
}

use super::*;

#[test]
fn spec_lookup_is_declarative() {
    // The orchestrator's "does this service need a server endpoint?" decision
    // is data, host-tested — not a hand-written match arm.
    assert!(exposes_server(b"abilitymgr"));
    assert!(exposes_server(b"windowd"));
    assert!(!exposes_server(b"definitely-not-a-service"));
    let targets: alloc::vec::Vec<ServiceId> =
        spec_for(b"abilitymgr").unwrap().routes_to.iter().map(|r| r.to).collect();
    // RFC-0111 §6: the launch authority asks policyd for the app's grants; RFC-0100 §3: it
    // pushes every app process's band to the one memory authority.
    assert_eq!(
        targets,
        [
            ServiceId::Bundlemgrd,
            ServiceId::Execd,
            ServiceId::Sessiond,
            ServiceId::Policyd,
            ServiceId::Memd
        ]
    );
}

#[test]
fn names_round_trip() {
    for (from, to) in REQUIRED_ROUTES {
        assert_eq!(ServiceId::from_name(from.name().as_bytes()), Some(*from));
        assert_eq!(ServiceId::from_name(to.name().as_bytes()), Some(*to));
    }
    assert_eq!(ServiceId::from_name(b"nope"), None);
}

#[test]
fn required_routes_are_distinct_and_non_self() {
    for (i, a) in REQUIRED_ROUTES.iter().enumerate() {
        assert_ne!(a.0, a.1, "self-route invalid: {a:?}");
        for b in &REQUIRED_ROUTES[i + 1..] {
            assert_ne!(a, b, "duplicate route {a:?}");
        }
    }
}

/// The two SSOTs must agree: every `ServiceSpec.routes_to` edge is a declared
/// `REQUIRED_ROUTES` entry. This is the check that fails on the host when a
/// service's route is added in one place but not the other.
#[test]
fn service_specs_match_required_routes() {
    for spec in SERVICE_SPECS {
        for route in spec.routes_to {
            assert!(
                REQUIRED_ROUTES.contains(&(spec.id, route.to)),
                "spec {:?} routes_to {:?} but it is not in REQUIRED_ROUTES",
                spec.id,
                route.to
            );
        }
    }
}

/// A `ReplyInbox` route without a reply inbox can never receive its replies —
/// catch the contradiction at test time, not as a silent runtime dead-end.
#[test]
fn reply_inbox_routes_require_reply_inbox() {
    for spec in SERVICE_SPECS {
        if spec.routes_to.iter().any(|r| r.kind == RouteKind::ReplyInbox) {
            assert!(spec.reply_inbox, "spec {:?} has ReplyInbox routes but no inbox", spec.id);
        }
    }
}

/// Conversely, every declared route whose `from` has a spec must be covered by
/// that spec's `routes_to` — so you cannot declare a route a service won't make.
#[test]
fn required_routes_covered_by_specs() {
    for (from, to) in REQUIRED_ROUTES {
        if let Some(spec) = SERVICE_SPECS.iter().find(|s| s.id == *from) {
            assert!(
                spec.routes_to.iter().any(|r| r.to == *to),
                "route {from:?}->{to:?} not covered by {from:?}'s spec"
            );
        }
    }
}

/// Cross-SSOT guard (RFC-0066, "better errors in future"): every service that
/// needs to *route* (per `service_topology`) MUST be granted `ipc.core` in the
/// policy SSOT (`policies/base.toml`) — otherwise the responder policy-denies its
/// route at runtime and the caller sees a silent "unreachable" (the exact bug
/// that cost a debug cycle: abilitymgr/windowd were missing from base.toml).
/// This makes that omission a `cargo test` failure instead of a boot hunt.
#[test]
fn routing_services_are_granted_ipc_core_in_policy() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../policies/base.toml");
    let toml =
        std::fs::read_to_string(&base).unwrap_or_else(|e| panic!("read {}: {e}", base.display()));

    for spec in SERVICE_SPECS {
        if spec.routes_to.is_empty() {
            continue;
        }
        // The policy authority is the one service this rule cannot apply to: the responder asks
        // POLICYD whether a requester may route, so a policyd route ask would be a question to
        // itself. policyd never asks — its declared legs are fixed-slot provisioning — and
        // granting it `ipc.core` would add a privilege that gates nothing (TASK-0324 P4f-2).
        if spec.id == ServiceId::Policyd {
            continue;
        }
        let name = spec.id.name();
        // Find the `[allow]` line for this service (quoted or bare key) and
        // require it to grant "ipc.core".
        let granted = toml.lines().any(|line| {
            let l = line.trim_start();
            (l.starts_with(&format!("\"{name}\"")) || l.starts_with(&format!("{name} ")))
                && l.contains('=')
                && l.contains("ipc.core")
        });
        assert!(
            granted,
            "service `{name}` routes ({:?}) but is not granted \"ipc.core\" in \
             policies/base.toml — add it to the [allow] table or it will be \
             policy-denied at boot (silent 'unreachable')",
            spec.routes_to
        );
    }
}
