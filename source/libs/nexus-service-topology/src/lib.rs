// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The declarative service topology (RFC-0066 / RFC-0069 / RFC-0093 §4) — service
//! ids, required routes, per-service expectations AND the capability slots that carry them.
//! ONE home read by init (which provisions the slots), by every service (which compiles
//! against the same constants) and by the app-child view in `nexus-sdk-routes`. Before
//! TASK-0324 P4 the same numbers lived three times: a bespoke init arm, a `const … SLOT`
//! in the consumer, and a comment describing the order — a service wired in one place and
//! not the other was a boot crash, not a compile error.
//!
//! Slots were migrated ONE CONSUMER PER PACKAGE (P4a-P4f). Since P4f-4 every declared service
//! is complete: `SlotPair::UNDECLARED` only marks what a service does not have (no server, no
//! inbox), and `test_reject_partial_slot_declaration` fails any spec whose server, inbox or
//! route is left undeclared — the atomicity rule enforced mechanically instead of by review.
//!
//! OWNERS: @runtime
//! STATUS: Production (TASK-0324 P4)
//! API_STABILITY: Stable within the workspace
//! TEST_COVERAGE: Unit tests below + `nexus-init` topology tests (policy/route cross-checks)

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// A capability slot pair as seen by the RECEIVING task.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SlotPair {
    /// Slot holding the SEND half.
    pub send: u32,
    /// Slot holding the RECV half.
    pub recv: u32,
}

impl SlotPair {
    /// Not yet migrated onto the declared arm (slot 0 is never a real endpoint slot).
    pub const UNDECLARED: Self = Self { send: 0, recv: 0 };

    /// A declared pair.
    pub const fn new(send: u32, recv: u32) -> Self {
        Self { send, recv }
    }

    /// Whether both halves are declared.
    pub const fn is_declared(&self) -> bool {
        self.send != 0 && self.recv != 0
    }
}

/// The control channel every child receives from init at fixed slots: `@reply`,
/// `@mint-pair`, route asks and the `@ready` announce all travel here (RFC-0093 §1/§2).
pub const CTRL_SLOTS: SlotPair = SlotPair::new(1, 2);

/// Where a service's OWN server endpoint lands: RECV at 3, SEND at 4 — the first two slots
/// after the control channel. A fleet convention, declared once (TASK-0324 P4f-1a): it used to
/// be `SlotPair::new(4, 3)` in every service module and a literal `new_with_slots(3, 4)`
/// fallback in every service that asked init for its own slots.
pub const SERVER_SLOTS: SlotPair = SlotPair::new(4, 3);

/// The slot every device MMIO window lands in. One convention for the whole fleet: init
/// grants at this slot and each driver maps from it — the number used to live once per
/// driver plus once in init, seven copies that had to agree by hand.
pub const DEVICE_MMIO_SLOT: u32 = 48;

/// The band for capabilities init grants a service AFTER it has started running (TASK-0324
/// P4f-3). The core plane resumes blkd, policyd and bundlemgrd before the wiring phase so
/// the system volume can be served; a running service allocates its own capabilities at the
/// lowest free slots, so a late grant declared low races those allocations — observed for
/// blkd in P4f-1b. Late grants to such a service live from here up, above anything a
/// service allocates itself. (policyd's audit inbox 0x9-0xB predates the band and is safe for a
/// stated reason: its slots 1-8 are all pinned before it resumes and it allocates nothing
/// before it is wired.)
pub const LATE_GRANT_BASE: u32 = 0xE0;

/// The boot-stage fence (ADR-0062, RFC-0093 §3), pinned into EVERY child at spawn time with
/// `Rights::WAIT` alone: a child may block for a stage, never release one for the fleet. One
/// fleet-wide slot, not a per-service declaration — every service holds the same fence.
pub const STAGE_FENCE_SLOT: u32 = 0x38;

/// Where a task's time right lands (RFC-0120, TASK-0365 P1): the capability its parent derived
/// for it and handed down before its first run — init to a service of the display chain and to
/// the app spawner, the app spawner to each app. One fleet-wide slot, empty in a task that was
/// given no time (it runs in the fair class). A holder takes from it only what it holds.
pub const TIME_RIGHT_SLOT: u32 = 0x3B;

/// The block plane's client slots (TASK-0315 wiring, TASK-0324 P4f-1b home): every
/// block-plane client (statefsd, vfsd, bootctld, updated, bundlemgrd) receives blkd's
/// request SEND at [`BLK_PLANE_REQ_SLOT`] and a private reply pair at [`BLK_PLANE_REPLY`],
/// in the same place in every table. The numbers lived in init's wiring and again in
/// `storage::blockproto`, whose comment promised "same numbers in every client's table".
pub const BLK_PLANE_REQ_SLOT: u32 = 0xF0;
/// The block plane's client reply pair (RECV 0xF1, SEND 0xF2).
pub const BLK_PLANE_REPLY: SlotPair = SlotPair::new(0xF2, 0xF1);

/// The virtio-input MMIO window slots (keyboard, pointer, tablet). Declared once for the
/// grant side (init) and the mapping side (hidrawd) — the block used to be a base constant
/// in init and a literal array in hidrawd that had to agree by hand.
pub const INPUT_MMIO_SLOTS: [u32; 3] = [50, 51, 52];

/// The syscon/pinctrl/GPIO window slots of the SoC glue owner (RFC-0106): one per provider
/// kind, indexed by `nexus_soc::ProviderKind as usize` — init grants a window into the slot of
/// the node's kind (by compatible), `socd` maps the slot of each kind it finds in the tree. A
/// tree without providers (QEMU virt) leaves all seven empty. The GPIO block joined at
/// TASK-0328 U3 (the lines a node's supplies are driven on).
pub const SYSCON_MMIO_SLOTS: [u32; 7] = [0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66];

/// A capability a service receives that is neither its server pair nor a route.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NamedSlot {
    /// Device MMIO window (driver services).
    Mmio,
    /// IRQ notification endpoint (driver services).
    IrqNotify,
    /// Settings push channel (RFC-0083 watch): the RECV half, drained per frame.
    SettingsWatchRecv,
    /// Settings push channel: the SEND half, cloned per `OP_WATCH` registration.
    SettingsWatchSend,
    /// Settings request channel.
    Settings,
    /// Session push channel (windowd, TASK-0324 P7-c): the RECV half.
    SessionWatchRecv,
    /// Session push channel: the SEND half, moved once with sessiond's `OP_WATCH`.
    SessionWatchSend,
    /// USB HID push channel (hidrawd, TASK-0253B, RFC-0099 §5): the RECV half, a waitset
    /// member — xhcid pushes the HID boot class's attaches, reports and detaches here.
    UsbHidRecv,
    /// USB HID push channel: the SEND half, moved once with the SUBSCRIBE to xhcid.
    UsbHidSend,
    /// The SEND half of the service's own request endpoint, for one that hands it to whom it cannot
    /// name: a WiFi driver gives it to the stack, which introduces it to the surfaces (RFC-0136).
    /// Pinned with the server pair, so it names the live endpoint after a respawn too.
    OwnRequestSend,
    /// Device-ring notify endpoint of the network stack (netstackd, RFC-0105 §1): the RECV half,
    /// a waitset member — the network driver signals frames and buffers it handed back
    /// (`rx_done`, `tx_done`) and a link change here, on RFC-0125's empty→non-empty edge.
    NetDeviceNotifyRecv,
    /// Device-ring notify endpoint: the SEND half, moved once to the plane's driver in netstackd's
    /// answer to its `ATTACH`.
    NetDeviceNotifySend,
    /// Ring notify endpoint of the network driver (virtionetd, RFC-0105 §1): the RECV half, a
    /// waitset member beside the device's line — the stack signals empty buffers (`rx_free`) and
    /// frames to send (`tx`) here.
    NetRingNotifyRecv,
    /// Ring notify endpoint: the SEND half, moved once to netstackd in the message after `ATTACH`.
    NetRingNotifySend,
    /// Socket event endpoint of a network client (RFC-0105 §2): the RECV half, a waitset member —
    /// the stack answers `OPEN` here (the session object moved along) and signals the session's
    /// event ring on RFC-0125's `cons_need_wake`.
    NetEventsRecv,
    /// Socket event endpoint: the SEND half, moved once to netstackd with the client's `OPEN`.
    NetEventsSend,
    /// Doorbell of the SD host service (sdhostd, RFC-0135): the RECV half, a waitset member
    /// beside the host's line — the function's driver signals operations here.
    SdioRequestNotifyRecv,
    /// Doorbell of the SD host service: the SEND half, a clone moved with its answer to `WAKE`.
    SdioRequestNotifySend,
    /// Doorbell of an SDIO function's driver (RFC-0135): the RECV half, a waitset member — the
    /// host service answers here and signals completions.
    SdioBusNotifyRecv,
    /// Doorbell of an SDIO function's driver: the SEND half, moved once with its `OPEN`.
    SdioBusNotifySend,
    /// Timer-notify endpoint (TASK-0324 P7-d): the RECV half, a waitset member. Pacing
    /// without a recv timeout — the kernel one-shot timer fires a frame here.
    TimerNotifyRecv,
    /// Timer-notify endpoint: the SEND half the service's kernel timer cap is bound to.
    TimerNotifySend,
    /// Child-death endpoint (TASK-0333 6a): the RECV half, a waitset member beside the
    /// server endpoint — the kernel writes one `OP_CHILD_EXITED` frame per dead child here,
    /// so the reaper of record (execd) wakes on a death instead of sweeping on its next
    /// request. A death is an event, never something polled.
    ChildExitRecv,
    /// Child-death endpoint: the SEND half bound with `child_exit_bind`.
    ChildExitSend,
    /// Memory-pressure endpoint (TASK-0333 6e, ADR-0085): the RECV half, a waitset member
    /// beside memd's server endpoint — the kernel writes one `OP_MEMORY_PRESSURE` frame per
    /// level change here. One sink for the whole system, held by the one memory authority.
    MemPressureRecv,
    /// Memory-pressure endpoint: the SEND half bound with `mem_pressure_bind`.
    MemPressureSend,
    /// Device-watchdog endpoint (TASK-0054C P2-b): the RECV half, a waitset member beside the
    /// device's IRQ endpoint. A device that never answers ends the wait through this timer —
    /// never through a receive deadline. Its own endpoint: one endpoint per timer.
    DeviceWatchdogRecv,
    /// Device-watchdog endpoint: the SEND half the watchdog timer cap is bound to.
    DeviceWatchdogSend,
    /// Boot-stage fence, WAIT rights only (ADR-0062).
    StageFence,
    /// A second server endpoint's RECV half (imed's on-screen-keyboard endpoint, which
    /// answers through the service's own server SEND half).
    OskServerRecv,
    /// policyd: RECV half of init's private route-check channel (is requester X allowed to
    /// route to Y).
    PolicyRouteCheckRecv,
    /// policyd: SEND half of the route-check channel (the verdict back to init).
    PolicyRouteCheckSend,
    /// policyd: RECV half of init's private exec-check channel.
    PolicyExecCheckRecv,
    /// policyd: SEND half of the exec-check channel.
    PolicyExecCheckSend,
    /// recv-wake probe (execd): SEND half of the ping endpoint.
    ProbePingSend,
    /// recv-wake probe (execd): RECV half of the ping endpoint.
    ProbePingRecv,
    /// recv-wake probe (execd): SEND half of the reply endpoint.
    ProbeReplySend,
    /// recv-wake probe (execd): RECV half of the reply endpoint.
    ProbeReplyRecv,
    /// The device tree, read-only (RFC-0098 C3): the harness reads its boot mode and
    /// profile from `/chosen/nexus,*` there, the block owner and the SoC glue their nodes,
    /// gpud the lane's display-mode request (RFC-0098 C7).
    DeviceTree,
    /// The kernel console ring, read-only (RFC-0107 Phase 2): the block owner — its one
    /// reader — keeps it in the boot trace.
    ConsoleRing,
}

/// One named slot binding of a service.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NamedSlotBinding {
    /// What the slot carries.
    pub name: NamedSlot,
    /// The slot number in the service's capability table.
    pub slot: u32,
}

/// Service identity.
mod ids;
/// The device planes a machine may lack and the services standing on them.
mod planes;
/// The route graph (required links, delivery kinds).
mod routes;
/// Per-service slot constants (split out of `specs` under the module-size ratchet).
pub mod slots;
/// Per-service declarations.
mod specs;
/// Declarations: the app platform.
mod specs_app;
/// Declarations: the proof harness.
mod specs_harness;
/// Declarations: the WiFi drivers.
mod specs_radio;
/// Declarations: the policy authority, entropy, the network edge.
mod specs_security;
/// Declarations: storage and boot.
mod specs_storage;
/// Declarations: the display and input chain.
mod specs_ui;
/// Boot stages: the monotone fence ladder every service is declared against.
pub mod stage;

/// The bootfs (ADR-0081): which of its files are not init's to spawn.
pub mod bootfs {
    /// File 0 of every bootfs: the program the kernel spawns — init itself.
    pub const INIT_FILE: &str = "init-lite";
    /// Files init hands to a service instead of spawning: `(file name, receiver, the receiver's
    /// slot)`. The kernel made each a sealed object; init transfers its capability (MAP) at the
    /// receiver's spawn — and at every respawn — before the receiver runs, so its image table
    /// is complete by construction. The launcher makes app processes and its two probes from its
    /// three; the compute broker makes a worker process per client from its one (ADR-0074).
    pub const HAND_OFFS: &[(&str, &str, u32)] = &[
        ("app-host", "execd", super::slots::execd::APPHOST_IMAGE),
        ("recv-wake-probe", "execd", super::slots::execd::RECVWAKE_IMAGE),
        ("heap-probe", "execd", super::slots::execd::HEAPPROBE_IMAGE),
        ("pinched-worker", "pinched", super::slots::pinched::WORKER_IMAGE),
    ];
}

pub use ids::ServiceId;
pub use planes::{
    client_of, driver_plane, drivers_of, needs_plane, net_drivers, net_medium, DevicePlane,
    NetMedium, Planes, PLANE_CLIENTS, PLANE_DRIVERS, PLANE_NEEDS,
};
pub use routes::{Route, RouteKind, REQUIRED_ROUTES};
pub use specs::{exposes_server, spec_for, ServiceSpec, SERVICE_SPECS};
pub use stage::Stage;

/// The declared slots for the route `from` → `to`, if the pair is declared.
#[must_use]
pub fn route_slots(from: ServiceId, to: ServiceId) -> Option<SlotPair> {
    let spec = SERVICE_SPECS.iter().find(|s| s.id == from)?;
    let route = spec.routes_to.iter().find(|r| r.to == to)?;
    route.slots.is_declared().then_some(route.slots)
}

/// The declared route `from` → `to`, if its slots are declared (the kind carries what a
/// `PrivateInbox` route needs beyond the pair).
#[must_use]
pub fn declared_route(from: ServiceId, to: ServiceId) -> Option<Route> {
    let spec = SERVICE_SPECS.iter().find(|s| s.id == from)?;
    let route = spec.routes_to.iter().find(|r| r.to == to)?;
    route.slots.is_declared().then_some(*route)
}

/// `true` if `(send, recv)` is exactly the declared route `from` → `to`. The proof harness checks
/// init's routing answers with it (TASK-0324 P4f-5): a responder that hands out anything but the
/// declaration fails the routing proof instead of passing it because a client object could be
/// constructed.
#[must_use]
pub fn route_matches(from: ServiceId, to: ServiceId, send: u32, recv: u32) -> bool {
    route_slots(from, to).is_some_and(|slots| slots.send == send && slots.recv == recv)
}

/// The declared slot for a named capability of `svc`.
#[must_use]
pub fn extra_slot(svc: ServiceId, name: NamedSlot) -> Option<u32> {
    let spec = SERVICE_SPECS.iter().find(|s| s.id == svc)?;
    spec.extra_slots.iter().find(|b| b.name == name).map(|b| b.slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    extern crate alloc;

    #[test]
    fn every_spec_id_is_unique() {
        let mut seen: Vec<ServiceId> = Vec::new();
        for spec in SERVICE_SPECS {
            assert!(!seen.contains(&spec.id), "duplicate spec for {:?}", spec.id);
            seen.push(spec.id);
        }
    }

    /// RFC-0107 Phase 2: the kernel console ring has ONE reader, the block owner that keeps it
    /// in the boot trace — no other service may even declare a slot init would pin it into.
    #[test]
    fn test_reject_a_second_console_ring_reader() {
        let readers: Vec<ServiceId> = SERVICE_SPECS
            .iter()
            .filter(|spec| spec.extra_slots.iter().any(|b| b.name == NamedSlot::ConsoleRing))
            .map(|spec| spec.id)
            .collect();
        assert_eq!(readers, [ServiceId::Blkd]);
    }

    /// RFC-0105 §1–§2: the network's notify channels are push channels — the receiver holds both
    /// halves and moves the SEND half to its peer by a message. A pair with one half declared is
    /// a channel init cannot mint; a SEND half whose peer is not connected to the holder by a
    /// declared route is a capability with nowhere declared to go.
    #[test]
    fn test_reject_a_net_notify_pair_without_its_half_or_its_peer() {
        let pairs = [
            (NamedSlot::NetDeviceNotifyRecv, NamedSlot::NetDeviceNotifySend),
            (NamedSlot::NetRingNotifyRecv, NamedSlot::NetRingNotifySend),
            (NamedSlot::NetEventsRecv, NamedSlot::NetEventsSend),
        ];
        let routes = |from: ServiceId, to: ServiceId| {
            SERVICE_SPECS
                .iter()
                .any(|spec| spec.id == from && spec.routes_to.iter().any(|r| r.to == to))
        };
        let is_driver = |id: ServiceId| driver_plane(id) == Some(DevicePlane::Net);
        for spec in SERVICE_SPECS {
            for (recv, send) in pairs {
                let (r, s) = (extra_slot(spec.id, recv), extra_slot(spec.id, send));
                assert_eq!(
                    r.is_some(),
                    s.is_some(),
                    "{:?}: {recv:?}/{send:?} half-declared",
                    spec.id
                );
                if r.is_none() {
                    continue;
                }
                // Who the SEND half is moved to, and the route that carries the move.
                let carried = match recv {
                    // The stack answers the driver's ATTACH: the driver routes to the stack.
                    NamedSlot::NetDeviceNotifyRecv => {
                        spec.id == ServiceId::Netstackd
                            && drivers_of(DevicePlane::Net).all(|d| routes(d, ServiceId::Netstackd))
                    }
                    // The driver's second message after ATTACH: it routes to the stack.
                    NamedSlot::NetRingNotifyRecv => {
                        is_driver(spec.id) && routes(spec.id, ServiceId::Netstackd)
                    }
                    // The client's OPEN: it routes to the stack.
                    _ => routes(spec.id, ServiceId::Netstackd),
                };
                assert!(carried, "{:?}: {send:?} has no declared peer route", spec.id);
            }
        }
        // The two device-ring channels exist exactly once, on the two ends of the ring.
        let holders = |name| -> Vec<ServiceId> {
            SERVICE_SPECS
                .iter()
                .filter(|s| extra_slot(s.id, name).is_some())
                .map(|s| s.id)
                .collect()
        };
        assert_eq!(holders(NamedSlot::NetDeviceNotifyRecv), [ServiceId::Netstackd]);
        // The ring notify's RECV half: exactly the Net plane's drivers (RFC-0105 §1 amendment).
        let drivers: Vec<ServiceId> = drivers_of(DevicePlane::Net).collect();
        assert_eq!(holders(NamedSlot::NetRingNotifyRecv), drivers);
    }

    /// RFC-0105 §1: the stack holds no device capability — no interrupt endpoint, no line.
    #[test]
    fn test_reject_a_device_line_at_the_network_stack() {
        assert_eq!(extra_slot(ServiceId::Netstackd, NamedSlot::IrqNotify), None);
        let line = Some(slots::virtionetd::IRQ_NOTIFY);
        assert_eq!(extra_slot(ServiceId::Virtionetd, NamedSlot::IrqNotify), line);
    }

    #[test]
    fn test_reject_partial_slot_declaration() {
        // A consumer is migrated ATOMICALLY (init arm + the consumer in one package). A spec
        // with some slots undeclared is exactly the half-migrated state that leaves a service
        // talking to slots nobody provisioned. Since P4f-4 there is no unmigrated spec left, so
        // the old "not migrated yet" exemption is gone: init's order-based transfer it
        // protected was deleted with it.
        for spec in SERVICE_SPECS {
            if spec.exposes_server {
                assert!(
                    spec.server_slots.is_declared(),
                    "{:?} is migrated but its server pair is undeclared",
                    spec.id
                );
            }
            if spec.reply_inbox {
                assert!(
                    spec.reply_slots.is_declared(),
                    "{:?} is migrated but its reply inbox is undeclared",
                    spec.id
                );
            }
            for route in spec.routes_to {
                assert!(
                    route.slots.is_declared(),
                    "{:?} is migrated but its route to {:?} is undeclared",
                    spec.id,
                    route.to
                );
            }
        }
    }

    #[test]
    fn test_reject_slot_collision_per_service() {
        for spec in SERVICE_SPECS {
            let mut used: Vec<u32> = Vec::new();
            let mut claim = |slot: u32, what: &str| {
                if slot == 0 {
                    return;
                }
                assert!(
                    !used.contains(&slot),
                    "{:?}: slot {slot} claimed twice (second claim: {what})",
                    spec.id
                );
                used.push(slot);
            };
            claim(spec.server_slots.send, "server send");
            claim(spec.server_slots.recv, "server recv");
            claim(spec.reply_slots.send, "reply send");
            claim(spec.reply_slots.recv, "reply recv");
            for route in spec.routes_to {
                claim(route.slots.send, "route send");
                // A ReplyInbox route answers on the service's ONE shared inbox by
                // definition — that slot is claimed once, above. Pointing such a route at
                // a different slot is the real defect, so assert the identity instead.
                if let RouteKind::PrivateInbox { inbox_send } = route.kind {
                    claim(route.slots.recv, "private inbox recv");
                    claim(inbox_send, "private inbox send");
                } else if route.kind == RouteKind::ReplyInbox {
                    if route.slots.is_declared() {
                        assert_eq!(
                            route.slots.recv, spec.reply_slots.recv,
                            "{:?}: ReplyInbox route to {:?} must answer on the shared inbox",
                            spec.id, route.to
                        );
                    }
                } else {
                    claim(route.slots.recv, "route recv");
                }
            }
            for binding in spec.extra_slots {
                claim(binding.slot, "named slot");
            }
        }
    }

    #[test]
    fn test_reject_slot_in_reserved_range() {
        // Fleet-wide slots are granted to EVERY service (the control channel) or to a whole
        // class of them (device MMIO, the input windows). A per-service declaration that lands
        // on one of them would be pinned into an occupied slot — the kernel refuses that
        // (`set_if_empty`), so the route would be dead at boot. Refuse it at compile-test time.
        let mut reserved: Vec<u32> = Vec::new();
        reserved.extend([CTRL_SLOTS.send, CTRL_SLOTS.recv, DEVICE_MMIO_SLOT, STAGE_FENCE_SLOT]);
        reserved.extend(INPUT_MMIO_SLOTS);
        reserved.extend(SYSCON_MMIO_SLOTS);
        reserved.extend([BLK_PLANE_REQ_SLOT, BLK_PLANE_REPLY.recv, BLK_PLANE_REPLY.send]);
        for spec in SERVICE_SPECS {
            let mut declared: Vec<(u32, &str)> = Vec::new();
            declared.push((spec.server_slots.send, "server send"));
            declared.push((spec.server_slots.recv, "server recv"));
            declared.push((spec.reply_slots.send, "reply send"));
            declared.push((spec.reply_slots.recv, "reply recv"));
            for route in spec.routes_to {
                declared.push((route.slots.send, "route send"));
                declared.push((route.slots.recv, "route recv"));
                if let RouteKind::PrivateInbox { inbox_send } = route.kind {
                    declared.push((inbox_send, "private inbox send"));
                }
            }
            for binding in spec.extra_slots {
                declared.push((binding.slot, "named slot"));
            }
            for (slot, what) in declared {
                assert!(
                    slot == 0 || !reserved.contains(&slot),
                    "{:?}: {what} declared in the fleet-reserved slot {slot}",
                    spec.id
                );
            }
        }
    }

    #[test]
    fn test_reject_service_missing_from_specs() {
        // Every process of the topology is declared — also one that holds nothing beyond the
        // control channel: an undeclared service is invisible to every slot test here.
        // `imed-osk` is not a process; it names imed's second server endpoint as a route target.
        for id in ServiceId::ALL {
            if id == ServiceId::ImedOsk {
                continue;
            }
            assert!(SERVICE_SPECS.iter().any(|spec| spec.id == id), "{id:?} has no ServiceSpec");
        }
    }

    #[test]
    fn test_reject_route_answer_diverging_from_declaration() {
        for spec in SERVICE_SPECS {
            for route in spec.routes_to {
                let slots = route.slots;
                assert!(route_matches(spec.id, route.to, slots.send, slots.recv));
                // A swapped pair, a shifted slot and a foreign slot are all divergence.
                if slots.send != slots.recv {
                    assert!(!route_matches(spec.id, route.to, slots.recv, slots.send));
                }
                assert!(!route_matches(spec.id, route.to, slots.send + 1, slots.recv));
                assert!(!route_matches(spec.id, route.to, slots.send, 0));
            }
        }
        // An undeclared route matches nothing, not even an all-zero answer.
        assert!(!route_matches(ServiceId::SelftestClient, ServiceId::Windowd, 0, 0));
        assert!(!route_matches(ServiceId::Touchd, ServiceId::Logd, 3, 4));
    }

    /// The services that count refusals from INSIDE a request handler (statefsd's quota gate,
    /// policyd's network seam, ingressd's gateway) hold their metricsd leg as declared slots.
    /// Without the declaration the counter asked init for the route, once, at the first refusal:
    /// init waited for statefsd at that moment and the boot stood (board, 2026-12-25). The flush
    /// itself moves no capability and waits for nothing (`nexus_metrics::deny_counter`), so the
    /// leg closes no cycle with metricsd's retention, which writes to statefsd.
    #[test]
    fn every_service_that_counts_refusals_has_its_leg_declared() {
        for id in [ServiceId::Statefsd, ServiceId::Policyd, ServiceId::Ingressd] {
            assert!(
                route_slots(id, ServiceId::Metricsd).is_some(),
                "{id:?} would have to ask init"
            );
        }
    }

    #[test]
    fn declared_slots_are_reachable_through_the_accessors() {
        for spec in SERVICE_SPECS {
            for route in spec.routes_to {
                assert_eq!(route_slots(spec.id, route.to).is_some(), route.slots.is_declared());
            }
            for binding in spec.extra_slots {
                assert_eq!(extra_slot(spec.id, binding.name), Some(binding.slot));
            }
        }
    }
}
