// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Service declarations for storage and boot — one named `ServiceSpec` per service;
//! `specs::SERVICE_SPECS` lists them. Split per plane under the module-size ratchet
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

/// The declaration of `keystored`.
pub(crate) const KEYSTORED: ServiceSpec = ServiceSpec {
    id: ServiceId::Keystored,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    // TASK-0324 P4f-2: its bespoke arm (~190 lines, mostly transfer tracing) is deleted; the
    // generic arm provisions it from this declaration.
    routes_to: &[
        Route {
            to: ServiceId::Statefsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::keystored::STATEFSD,
        },
        Route { to: ServiceId::Logd, kind: RouteKind::ReplyInbox, slots: slots::keystored::LOGD },
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::keystored::POLICYD,
        },
        Route { to: ServiceId::Rngd, kind: RouteKind::ReplyInbox, slots: slots::keystored::RNGD },
        Route {
            to: ServiceId::Sessiond,
            kind: RouteKind::ReplyInbox,
            slots: slots::keystored::SESSIOND,
        },
    ],
    announce: true,
    server_slots: slots::keystored::SERVER,
    reply_slots: slots::keystored::REPLY,
    extra_slots: &[
        NamedSlotBinding {
            name: NamedSlot::SessionWatchRecv,
            slot: slots::keystored::SESSION_WATCH.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::SessionWatchSend,
            slot: slots::keystored::SESSION_WATCH.send,
        },
        // RFC-0138 part 2: a grant ends 30 s after its proof (one kernel one-shot).
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::keystored::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::keystored::TIMER.send },
    ],
};

/// The declaration of `vfsd`.
pub(crate) const VFSD: ServiceSpec = ServiceSpec {
    id: ServiceId::Vfsd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[Route {
        to: ServiceId::Packagefsd,
        kind: RouteKind::ReplyInbox,
        slots: slots::vfsd::PACKAGEFSD,
    }],
    announce: false,
    server_slots: slots::vfsd::SERVER,
    reply_slots: slots::vfsd::REPLY,
    extra_slots: &[],
};

/// The declaration of `packagefsd`.
pub(crate) const PACKAGEFSD: ServiceSpec = ServiceSpec {
    id: ServiceId::Packagefsd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[Route {
        to: ServiceId::Bundlemgrd,
        kind: RouteKind::ReplyInbox,
        slots: slots::packagefsd::BUNDLEMGRD,
    }],
    announce: false,
    server_slots: slots::packagefsd::SERVER,
    reply_slots: slots::packagefsd::REPLY,
    extra_slots: &[],
};

/// The declaration of `statefsd`.
pub(crate) const STATEFSD: ServiceSpec = ServiceSpec {
    id: ServiceId::Statefsd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::statefsd::POLICYD,
        },
        Route { to: ServiceId::Logd, kind: RouteKind::ReplyInbox, slots: slots::statefsd::LOGD },
        Route {
            to: ServiceId::Metricsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::statefsd::METRICSD,
        },
    ],
    announce: true,
    server_slots: slots::statefsd::SERVER,
    reply_slots: slots::statefsd::REPLY,
    extra_slots: &[],
};

// TASK-0315: the block-plane owner (TASK-0246: `blkd`, whatever its backend). Its one outbound
// call is socd's bring-up of the disk's node (P4c), answered on its own inbox; its interrupt
// wake is the named IRQ-notify slot, and the read-only tree (P4b) holds the loader's record of
// the disk it was granted.
/// The declaration of `blkd`.
pub(crate) const BLKD: ServiceSpec = ServiceSpec {
    id: ServiceId::Blkd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[Route {
        to: ServiceId::Socd,
        kind: RouteKind::ReplyInbox,
        slots: slots::blkd::SOCD,
    }],
    announce: true,
    server_slots: slots::blkd::SERVER,
    reply_slots: slots::blkd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::IrqNotify, slot: slots::blkd::IRQ_NOTIFY },
        NamedSlotBinding { name: NamedSlot::DeviceWatchdogRecv, slot: slots::blkd::WATCHDOG.recv },
        NamedSlotBinding { name: NamedSlot::DeviceWatchdogSend, slot: slots::blkd::WATCHDOG.send },
        NamedSlotBinding { name: NamedSlot::DeviceTree, slot: slots::blkd::DEVICE_TREE },
        NamedSlotBinding { name: NamedSlot::ConsoleRing, slot: slots::blkd::CONSOLE_RING },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::blkd::TRACE_TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::blkd::TRACE_TIMER.send },
    ],
};

/// The declaration of `socd` (RFC-0106): the SoC glue owner. Its server pair is
/// pre-minted (the harness's client side is distributed at boot); it asks policyd
/// whether a requester holds `soc.glue`; the tree alias lands in its declared
/// slot; the seven provider windows land in `SYSCON_MMIO_SLOTS` by kind.
pub(crate) const SOCD: ServiceSpec = ServiceSpec {
    id: ServiceId::Socd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route { to: ServiceId::Policyd, kind: RouteKind::ReplyInbox, slots: slots::socd::POLICYD },
        Route { to: ServiceId::Logd, kind: RouteKind::ReplyInbox, slots: slots::socd::LOGD },
    ],
    announce: false,
    server_slots: slots::socd::SERVER,
    reply_slots: slots::socd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::DeviceTree, slot: slots::socd::DEVICE_TREE },
        // TASK-0328 U3: a bring-up's settle (a supply's start-up delay) on a kernel one-shot.
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::socd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::socd::TIMER.send },
    ],
};

// Batch 4 (amended by TASK-0049C): logd persists evidence-class records
// to statefsd (spill txns via its CAP_MOVE reply inbox — never the
// shared response queue).
/// The declaration of `logd`.
pub(crate) const LOGD: ServiceSpec = ServiceSpec {
    id: ServiceId::Logd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[Route {
        to: ServiceId::Statefsd,
        kind: RouteKind::ReplyInbox,
        slots: slots::logd::STATEFSD,
    }],
    announce: true,
    server_slots: slots::logd::SERVER,
    reply_slots: slots::logd::REPLY,
    extra_slots: &[],
};

// bootctld: single boot-state authority (TASK-0050, ADR-0055). Exposes a
// server (updated/init/selftest are clients). BESPOKE-wired with FIXED
// slots (inbox 5/6, statefsd send 7): its statefs attach must not
// resolve routes — init calls the boot-attempt handshake before the
// responder serves, so a responder-dependent attach would deadlock.
/// The declaration of `bootctld`.
pub(crate) const BOOTCTLD: ServiceSpec = ServiceSpec {
    id: ServiceId::Bootctld,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Statefsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::bootctld::STATEFSD,
        },
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::bootctld::POLICYD,
        },
    ],
    announce: true,
    server_slots: slots::bootctld::SERVER,
    reply_slots: slots::bootctld::REPLY,
    extra_slots: &[],
};

/// The declaration of `updated`.
// TASK-0324 P4f-3: off its bespoke arm; every leg is declared and pinned by the generic arm.
pub(crate) const UPDATED: ServiceSpec = ServiceSpec {
    id: ServiceId::Updated,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Bundlemgrd,
            kind: RouteKind::ReplyInbox,
            slots: slots::updated::BUNDLEMGRD,
        },
        Route {
            to: ServiceId::Keystored,
            kind: RouteKind::SharedResponse,
            slots: slots::updated::KEYSTORED,
        },
        Route {
            to: ServiceId::Statefsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::updated::STATEFSD,
        },
        Route { to: ServiceId::Vfsd, kind: RouteKind::ReplyInbox, slots: slots::updated::VFSD },
        Route {
            to: ServiceId::Bootctld,
            kind: RouteKind::ReplyInbox,
            slots: slots::updated::BOOTCTLD,
        },
        Route {
            to: ServiceId::Policyd,
            kind: RouteKind::ReplyInbox,
            slots: slots::updated::POLICYD,
        },
        Route { to: ServiceId::Logd, kind: RouteKind::ReplyInbox, slots: slots::updated::LOGD },
    ],
    announce: true,
    server_slots: slots::updated::SERVER,
    reply_slots: slots::updated::REPLY,
    extra_slots: &[],
};

/// The declaration of `i2cd` (RFC-0130, TASK-0138 P2, TASK-0299 P2): the I2C controllers' one
/// owner, an I2c plane driver (resumed only when the tree names an enabled controller). Its
/// windows are `slots::i2cd::MMIO` (one `device.mmio.i2c` grant per controller, the first the
/// fleet-wide `DEVICE_MMIO_SLOT`); its loop waits on its server endpoint, one notify endpoint for
/// every controller's line and a one-shot. Outbound on one inbox: policyd (the requester's
/// `i2c.<class>`) and socd (each controller node, RFC-0106).
pub(crate) const I2CD: ServiceSpec = ServiceSpec {
    id: ServiceId::I2cd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route { to: ServiceId::Policyd, kind: RouteKind::ReplyInbox, slots: slots::i2cd::POLICYD },
        Route { to: ServiceId::Socd, kind: RouteKind::ReplyInbox, slots: slots::i2cd::SOCD },
    ],
    announce: false,
    server_slots: slots::i2cd::SERVER,
    reply_slots: slots::i2cd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::IrqNotify, slot: slots::i2cd::IRQ_NOTIFY },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::i2cd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::i2cd::TIMER.send },
        NamedSlotBinding { name: NamedSlot::DeviceTree, slot: slots::i2cd::DEVICE_TREE },
    ],
};

/// The declaration of `sdhostd` (ADR-0114, RFC-0135, TASK-0248 P2): the owner of the register page
/// the SDIO host lies in, the Sdio plane's driver. It asks socd for the hosts' nodes and tells the
/// function's driver when what that holds is void; everything else reaches it as a request.
pub(crate) const SDHOSTD: ServiceSpec = ServiceSpec {
    id: ServiceId::Sdhostd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route { to: ServiceId::Socd, kind: RouteKind::ReplyInbox, slots: slots::sdhostd::SOCD },
        Route { to: ServiceId::Wifid, kind: RouteKind::ReplyInbox, slots: slots::sdhostd::WIFID },
    ],
    announce: false,
    server_slots: slots::sdhostd::SERVER,
    reply_slots: slots::sdhostd::REPLY,
    extra_slots: &[
        NamedSlotBinding { name: NamedSlot::IrqNotify, slot: slots::sdhostd::IRQ_NOTIFY },
        NamedSlotBinding {
            name: NamedSlot::SdioRequestNotifyRecv,
            slot: slots::sdhostd::REQ_NOTIFY.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::SdioRequestNotifySend,
            slot: slots::sdhostd::REQ_NOTIFY.send,
        },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::sdhostd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::sdhostd::TIMER.send },
        NamedSlotBinding {
            name: NamedSlot::DeviceWatchdogRecv,
            slot: slots::sdhostd::WATCHDOG.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::DeviceWatchdogSend,
            slot: slots::sdhostd::WATCHDOG.send,
        },
        NamedSlotBinding { name: NamedSlot::DeviceTree, slot: slots::sdhostd::DEVICE_TREE },
    ],
};

/// The declaration of `time-syncd` (RFC-0131, ADR-0110, TASK-0299): every time source. It
/// reads the RTC the tree names (an MMIO window granted by init, or a function through i2cd)
/// and asks SNTP servers over one netstackd session; time enters timed only through it. Not a
/// plane driver: it runs where the machine has no network too (the RTC alone).
pub(crate) const TIME_SYNCD: ServiceSpec = ServiceSpec {
    id: ServiceId::TimeSyncd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        Route {
            to: ServiceId::Netstackd,
            kind: RouteKind::ReplyInbox,
            slots: slots::time_syncd::NETSTACKD,
        },
        Route {
            to: ServiceId::Timed,
            kind: RouteKind::ReplyInbox,
            slots: slots::time_syncd::TIMED,
        },
        Route {
            to: ServiceId::Settingsd,
            kind: RouteKind::ReplyInbox,
            slots: slots::time_syncd::SETTINGSD,
        },
        Route { to: ServiceId::I2cd, kind: RouteKind::ReplyInbox, slots: slots::time_syncd::I2CD },
    ],
    announce: false,
    server_slots: slots::time_syncd::SERVER,
    reply_slots: slots::time_syncd::REPLY,
    extra_slots: &[
        NamedSlotBinding {
            name: NamedSlot::NetEventsRecv,
            slot: slots::time_syncd::NET_EVENTS.recv,
        },
        NamedSlotBinding {
            name: NamedSlot::NetEventsSend,
            slot: slots::time_syncd::NET_EVENTS.send,
        },
        NamedSlotBinding { name: NamedSlot::TimerNotifyRecv, slot: slots::time_syncd::TIMER.recv },
        NamedSlotBinding { name: NamedSlot::TimerNotifySend, slot: slots::time_syncd::TIMER.send },
        NamedSlotBinding {
            name: NamedSlot::SettingsWatchRecv,
            slot: slots::time_syncd::WATCH_RECV,
        },
        NamedSlotBinding {
            name: NamedSlot::SettingsWatchSend,
            slot: slots::time_syncd::WATCH_SEND,
        },
        NamedSlotBinding { name: NamedSlot::DeviceTree, slot: slots::time_syncd::DEVICE_TREE },
    ],
};
