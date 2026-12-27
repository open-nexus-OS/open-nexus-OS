// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Service declarations for the WiFi drivers (ADR-0115, RFC-0136): Net plane drivers that
//! hold no device window, and beyond another net driver's legs the ones a radio needs to join a
//! network: the settings, the vault and the entropy authority.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Stable within the workspace
//! TEST_COVERAGE: crate tests in lib.rs + `nexus-init` route/policy cross-checks

use crate::specs::ServiceSpec;
use crate::specs_harness::inbox;
use crate::Stage;
use crate::{slots, NamedSlot, NamedSlotBinding, ServiceId};

const fn named(name: NamedSlot, slot: u32) -> NamedSlotBinding {
    NamedSlotBinding { name, slot }
}

/// The declaration of `wifid` (ADR-0115, RFC-0135, TASK-0248 P2): the WiFi chip's driver process. The
/// chip is behind the SD host service, its one leg beyond the simulated radio's.
pub(crate) const WIFID: ServiceSpec = ServiceSpec {
    id: ServiceId::Wifid,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        inbox(ServiceId::Netstackd, slots::wifid::NETSTACKD),
        inbox(ServiceId::Sdhostd, slots::wifid::SDHOSTD),
        inbox(ServiceId::Settingsd, slots::wifid::SETTINGSD),
        inbox(ServiceId::Keystored, slots::wifid::KEYSTORED),
        inbox(ServiceId::Rngd, slots::wifid::RNGD),
    ],
    announce: false,
    server_slots: slots::wifid::SERVER,
    reply_slots: slots::wifid::REPLY,
    extra_slots: &[
        named(NamedSlot::SdioBusNotifyRecv, slots::wifid::BUS_NOTIFY.recv),
        named(NamedSlot::SdioBusNotifySend, slots::wifid::BUS_NOTIFY.send),
        named(NamedSlot::NetRingNotifyRecv, slots::wifid::RING_NOTIFY.recv),
        named(NamedSlot::NetRingNotifySend, slots::wifid::RING_NOTIFY.send),
        named(NamedSlot::TimerNotifyRecv, slots::wifid::TIMER.recv),
        named(NamedSlot::TimerNotifySend, slots::wifid::TIMER.send),
        named(NamedSlot::SettingsWatchRecv, slots::wifid::WATCH.recv),
        named(NamedSlot::SettingsWatchSend, slots::wifid::WATCH.send),
        named(NamedSlot::OwnRequestSend, slots::wifid::OWN_REQUEST),
    ],
};

/// The declaration of `wlansimd` (RFC-0136, TASK-0249 P3): the simulated radio of a proof machine.
/// It is no client of a bus and holds no device: the modelled chip is in the process.
pub(crate) const WLANSIMD: ServiceSpec = ServiceSpec {
    id: ServiceId::Wlansimd,
    stage: Stage::Platform,
    exposes_server: true,
    reply_inbox: true,
    routes_to: &[
        inbox(ServiceId::Netstackd, slots::wlansimd::NETSTACKD),
        inbox(ServiceId::Settingsd, slots::wlansimd::SETTINGSD),
        inbox(ServiceId::Keystored, slots::wlansimd::KEYSTORED),
        inbox(ServiceId::Rngd, slots::wlansimd::RNGD),
    ],
    announce: false,
    server_slots: slots::wlansimd::SERVER,
    reply_slots: slots::wlansimd::REPLY,
    extra_slots: &[
        named(NamedSlot::IrqNotify, slots::wlansimd::IRQ_NOTIFY),
        named(NamedSlot::NetRingNotifyRecv, slots::wlansimd::RING_NOTIFY.recv),
        named(NamedSlot::NetRingNotifySend, slots::wlansimd::RING_NOTIFY.send),
        named(NamedSlot::TimerNotifyRecv, slots::wlansimd::TIMER.recv),
        named(NamedSlot::TimerNotifySend, slots::wlansimd::TIMER.send),
        named(NamedSlot::SettingsWatchRecv, slots::wlansimd::WATCH.recv),
        named(NamedSlot::SettingsWatchSend, slots::wlansimd::WATCH.send),
        named(NamedSlot::OwnRequestSend, slots::wlansimd::OWN_REQUEST),
    ],
};
