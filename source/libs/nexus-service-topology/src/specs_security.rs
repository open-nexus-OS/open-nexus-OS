// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Service declarations for the policy authority, entropy and the network edge (the
//! stack, its device driver, the gateway, the bus) —
//! one named `ServiceSpec` per service; `specs::SERVICE_SPECS` lists them. Split per plane under the module-size ratchet
//! (TASK-0324 P4f-2) so the table can keep growing without a monolith.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace
//! TEST_COVERAGE: crate tests in lib.rs + `nexus-init` route/policy cross-checks

use crate::routes::Route;
use crate::routes::RouteKind;
use crate::specs::ServiceSpec;
use crate::Stage;
use crate::{slots, NamedSlot, NamedSlotBinding, ServiceId};

/// The declaration of `policyd`.
pub(crate) const POLICYD: ServiceSpec = ServiceSpec {
    id: ServiceId::Policyd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    // TASK-0324 P4f-2: the policy authority. Its server pair and init's two check channels
    // are pinned in the core plane (policyd runs before the wiring phase); the generic arm
    // provisions the audit inbox, the logd and the metricsd leg. It never routes through the
    // responder, which is why it holds no `ipc.core` grant (see the policy coverage test).
    routes_to: &[
        Route { to: ServiceId::Logd, kind: RouteKind::ReplyInbox, slots: slots::policyd::LOGD },
        Route {
            to: ServiceId::Metricsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::policyd::METRICSD,
        },
    ],
    announce: true,
    server_slots: slots::policyd::SERVER,
    reply_slots: slots::policyd::REPLY,
    extra_slots: &[
        NamedSlotBinding {
            name: NamedSlot::PolicyRouteCheckRecv,
            slot: slots::policyd::ROUTE_CHECK.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::PolicyRouteCheckSend,
            slot: slots::policyd::ROUTE_CHECK.send,
        },
        NamedSlotBinding {
            name: NamedSlot::PolicyExecCheckRecv,
            slot: slots::policyd::EXEC_CHECK.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::PolicyExecCheckSend,
            slot: slots::policyd::EXEC_CHECK.send,
        },
    ],
};

// RFC-0069 batches 1+2: regular services wired ENTIRELY from the spec (the
// bespoke arms are deleted). Their server pair is PRE-MINTED (see
// `Endpoints::server_pair`) — the generic arm transfers it instead of
// creating a fresh endpoint; `announce: false` because the deleted arms
// printed nothing.
/// The declaration of `rngd`.
pub(crate) const RNGD: ServiceSpec = ServiceSpec {
    id: ServiceId::Rngd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route { to: ServiceId::Logd, kind: RouteKind::ReplyInbox, slots: slots::rngd::LOGD },
        Route { to: ServiceId::Policyd, kind: RouteKind::ReplyInbox, slots: slots::rngd::POLICYD },
        // TASK-0194 P1 (ADR-0108): the SoC TRNG's node through socd (RFC-0106).
        Route { to: ServiceId::Socd, kind: RouteKind::ReplyInbox, slots: slots::rngd::SOCD },
    ],
    announce: false,
    server_slots: slots::rngd::SERVER,
    reply_slots: slots::rngd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::rngd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::rngd::TIMER.send },
        NamedSlotBinding { name: NamedSlot::DeviceTree, slot: slots::rngd::DEVICE_TREE },
    ],
};

// RFC-0092 (TASK-0052 P3): both legs are CAP_MOVE reply-inbox routes —
// policyd answers the delegated `net.expose` check, netstackd answers
// every facade RPC on the same inbox (the gateway drains one RPC at a
// time, so the two never interleave).
/// The declaration of `ingressd`.
pub(crate) const INGRESSD: ServiceSpec = ServiceSpec {
    id: ServiceId::Ingressd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::ingressd::POLICYD,
        },
        Route {
            to: ServiceId::Netstackd,
            kind: RouteKind::ReplyInbox,
            slots: slots::ingressd::NETSTACKD,
        },
        Route {
            to: ServiceId::Metricsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::ingressd::METRICSD,
        },
    ],
    announce: true,
    server_slots: slots::ingressd::SERVER,
    reply_slots: slots::ingressd::REPLY,
    extra_slots: &[
        // RFC-0105 §2: its socket event endpoint (the SEND half moved with `OPEN`) — the
        // gateway's only clock-free wake beside its server; no timer (TASK-0375 P3).
        NamedSlotBinding { name: NamedSlot::NetEventsRecv, slot: slots::ingressd::NET_EVENTS.recv },
        NamedSlotBinding { name: NamedSlot::NetEventsSend, slot: slots::ingressd::NET_EVENTS.send },
    ],
};

/// The declaration of `fetchd` (ADR-0112, RFC-0129, TASK-0194 P2): an HTTPS GET for a holder of
/// `net.fetch`. Every leg answers on its one CAP_MOVE inbox (it makes one call at a time); the
/// stack's socket events and one one-shot are members of its loop.
pub(crate) const FETCHD: ServiceSpec = ServiceSpec {
    id: ServiceId::Fetchd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Netstackd,
            kind: RouteKind::ReplyInbox,
            slots: slots::fetchd::NETSTACKD,
        },
        Route { to: ServiceId::Timed, kind: RouteKind::ReplyInbox, slots: slots::fetchd::TIMED },
        Route { to: ServiceId::Rngd, kind: RouteKind::ReplyInbox, slots: slots::fetchd::RNGD },
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::fetchd::POLICYD,
        },
        Route { to: ServiceId::Vfsd, kind: RouteKind::ReplyInbox, slots: slots::fetchd::VFSD },
    ],
    announce: false,
    server_slots: slots::fetchd::SERVER,
    reply_slots: slots::fetchd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::NetEventsRecv, slot: slots::fetchd::NET_EVENTS.recv },
        NamedSlotBinding { name: NamedSlot::NetEventsSend, slot: slots::fetchd::NET_EVENTS.send },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::fetchd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::fetchd::TIMER.send },
    ],
};

/// The declaration of `netstackd`.
// TASK-0324 P4f-4: off its bespoke arm (literal pins 5/6 + 7/8/9, plus a duplicate server pair).
pub(crate) const NETSTACKD: ServiceSpec = ServiceSpec {
    id: ServiceId::Netstackd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::netstackd::POLICYD,
        },
        Route {
            to: ServiceId::Settingsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::netstackd::SETTINGSD,
        },
    ],
    announce: true,
    server_slots: slots::netstackd::SERVER,
    reply_slots: slots::netstackd::REPLY,
    extra_slots: &[
        // RFC-0105 amendment 2026-12-17: the interface's switch is a settings key the stack
        // follows by a watch.
        NamedSlotBinding { name: NamedSlot::SettingsWatchRecv, slot: slots::netstackd::WATCH.recv },
        NamedSlotBinding { name: NamedSlot::SettingsWatchSend, slot: slots::netstackd::WATCH.send },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::netstackd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::netstackd::TIMER.send },
        // RFC-0105 §1: the device ring's notify endpoint (the SEND half moved to the plane's
        // driver in the answer to its `ATTACH`). The stack holds no device capability.
        NamedSlotBinding {
            name: NamedSlot::NetDeviceNotifyRecv,
            slot: slots::netstackd::DEVICE_NOTIFY.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::NetDeviceNotifySend,
            slot: slots::netstackd::DEVICE_NOTIFY.send,
        },
    ],
};

/// The declaration of `virtionetd` (RFC-0105 §1, ADR-0106, TASK-0375): the network device's
/// driver process, the net plane's owner. Its window is the fleet-wide `DEVICE_MMIO_SLOT`
/// (`device.mmio.net`, granted by init from the device tree — not a named slot: the fleet-reserved
/// slot is refused as a declaration); its loop waits on its server endpoint, the device's line and
/// the stack's ring notify. Its one outbound leg is the stack: `ATTACH` with the device ring, then
/// the ring notify's SEND half; the stack's answer arrives on its inbox.
pub(crate) const VIRTIONETD: ServiceSpec = ServiceSpec {
    id: ServiceId::Virtionetd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[Route {
        to: ServiceId::Netstackd,
        kind: RouteKind::ReplyInbox,
        slots: slots::virtionetd::NETSTACKD,
    }],
    announce: false,
    server_slots: slots::virtionetd::SERVER,
    reply_slots: slots::virtionetd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::IrqNotify, slot: slots::virtionetd::IRQ_NOTIFY },
        NamedSlotBinding {
            name: NamedSlot::NetRingNotifyRecv,
            slot: slots::virtionetd::RING_NOTIFY.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::NetRingNotifySend,
            slot: slots::virtionetd::RING_NOTIFY.send,
        },
    ],
};

/// The declaration of `emacd` (RFC-0105 §1, TASK-0138 P1): the board MAC's driver process, a
/// Net plane driver beside virtionetd (the tree decides which one runs). The net-driver table
/// as virtionetd's plus the one-shot of its `Device` deadline, the tree, and two more legs on
/// the same inbox: socd (its node and the PHY's, RFC-0106) and i2cd (the MAC address cell,
/// RFC-0130).
pub(crate) const EMACD: ServiceSpec = ServiceSpec {
    id: ServiceId::Emacd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Netstackd,
            kind: RouteKind::ReplyInbox,
            slots: slots::emacd::NETSTACKD,
        },
        Route { to: ServiceId::Socd, kind: RouteKind::ReplyInbox, slots: slots::emacd::SOCD },
        Route { to: ServiceId::I2cd, kind: RouteKind::ReplyInbox, slots: slots::emacd::I2CD },
    ],
    announce: false,
    server_slots: slots::emacd::SERVER,
    reply_slots: slots::emacd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::IrqNotify, slot: slots::emacd::IRQ_NOTIFY },
        NamedSlotBinding {
            name: NamedSlot::NetRingNotifyRecv,
            slot: slots::emacd::RING_NOTIFY.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::NetRingNotifySend,
            slot: slots::emacd::RING_NOTIFY.send,
        },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::emacd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::emacd::TIMER.send },
        NamedSlotBinding { name: NamedSlot::DeviceTree, slot: slots::emacd::DEVICE_TREE },
    ],
};

/// The declaration of `wifid` (ADR-0115, RFC-0135, TASK-0248 P2): the WiFi chip's driver process, a
/// Net plane driver without a device window: the chip is behind the SD host service, the one leg it
/// has beyond another net driver's.
pub(crate) const WIFID: ServiceSpec = ServiceSpec {
    id: ServiceId::Wifid,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Netstackd,
            kind: RouteKind::ReplyInbox,
            slots: slots::wifid::NETSTACKD,
        },
        Route { to: ServiceId::Sdhostd, kind: RouteKind::ReplyInbox, slots: slots::wifid::SDHOSTD },
    ],
    announce: false,
    server_slots: slots::wifid::SERVER,
    reply_slots: slots::wifid::REPLY,
    extra_slots: &[
        NamedSlotBinding {
            name: NamedSlot::SdioBusNotifyRecv,
            slot: slots::wifid::BUS_NOTIFY.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::SdioBusNotifySend,
            slot: slots::wifid::BUS_NOTIFY.send,
        },
        NamedSlotBinding {
            name: NamedSlot::NetRingNotifyRecv,
            slot: slots::wifid::RING_NOTIFY.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::NetRingNotifySend,
            slot: slots::wifid::RING_NOTIFY.send,
        },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::wifid::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::wifid::TIMER.send },
    ],
};

/// The declaration of `dsoftbusd`.
// TASK-0324 P4f-4: off its bespoke arm.
pub(crate) const DSOFTBUSD: ServiceSpec = ServiceSpec {
    id: ServiceId::Dsoftbusd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Netstackd,
            kind: RouteKind::ReplyInbox,
            slots: slots::dsoftbusd::NETSTACKD,
        },
        Route {
            to: ServiceId::Samgrd,
            kind: RouteKind::ReplyInbox,
            slots: slots::dsoftbusd::SAMGRD,
        },
        Route {
            to: ServiceId::Bundlemgrd,
            kind: RouteKind::ReplyInbox,
            slots: slots::dsoftbusd::BUNDLEMGRD,
        },
        Route {
            to: ServiceId::Packagefsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::dsoftbusd::PACKAGEFSD,
        },
        Route {
            to: ServiceId::Statefsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::dsoftbusd::STATEFSD,
        },
        Route { to: ServiceId::Logd, kind: RouteKind::ReplyInbox, slots: slots::dsoftbusd::LOGD },
        // ADR-0107: the bus is the one seam that asks for a remote principal's rights.
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::dsoftbusd::POLICYD,
        },
        // RFC-0128 D2.21/D2.22: server-side spans and the obs/metrics deputy.
        Route {
            to: ServiceId::Metricsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::dsoftbusd::METRICSD,
        },
    ],
    announce: true,
    server_slots: slots::dsoftbusd::SERVER,
    reply_slots: slots::dsoftbusd::REPLY,
    extra_slots: &[
        // RFC-0105 §2: its socket event endpoint (the SEND half moved with `OPEN`).
        NamedSlotBinding {
            name: NamedSlot::NetEventsRecv,
            slot: slots::dsoftbusd::NET_EVENTS.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::NetEventsSend,
            slot: slots::dsoftbusd::NET_EVENTS.send,
        },
        // RFC-0128 §4: the one-shot of its service loop's three declared deadline sources.
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::dsoftbusd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::dsoftbusd::TIMER.send },
    ],
};
