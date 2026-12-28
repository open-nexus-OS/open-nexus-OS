// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an interface's LEVEL as its readers get it (RFC-0105 amendment 2026-12-17): the
//! one `IfInfo` the stack builds per interface — encoded for `IF_INFO`, formatted for the
//! console's state line —, the `LINK` edge for every full session, and the configuration counter
//! that moves when the level does. The role (`address`) decides the state; nothing here does.
//! A status session (amendment 2026-12-28) gets none of it: it hears `STATUS`, a word of four
//! bits and the medium built here from the same sources and from no `IfInfo`.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (`net: state …` is a marker contract; `nx net status` parses it)
//! TEST_COVERAGE: `tests/contract/level.rs` (the reply per state, the link edge without an
//!   address, the state line once per level and free of addresses, the `IF_INFO` rejects)
//!
//! INVARIANTS:
//! - One builder: the reply and the line are two renderings of the same `IfInfo`.
//! - The state line carries classes and counts, never an address, a MAC or a server
//!   (`nexus_net::wire::StateLine`); it is printed when what it says changed, not per turn.
//! - `config` moves with every change of the reply's content, its two countdowns excepted.
//! - `LINK` goes to full sessions only, `STATUS` to status sessions only; a `STATUS` word holds
//!   no address, no hardware address and no counter of the level's.

use nexus_driverkit::netring::LINK_UP;
use nexus_net::layout::{event, Event, IfStatus, SESSION_SOCK};
use nexus_net::wire::{
    if_state, medium, IfInfo, StateLine, IF_ADMIN_DOWN, IF_CONFIGURED, IF_GATEWAY, IF_LEASED,
    NO_TIME,
};
use nexus_net_os::engine::NicId;

use super::address::{Admin, IfaceState};
use super::ifaces::{wire_medium, CABLE, MAX_IFACES};
use super::state::{Kind, Stack, Sys};

const NS_PER_S: u64 = 1_000_000_000;

/// What the stack last reported of an interface.
#[derive(Default)]
pub(crate) struct Level {
    /// The level with its counter and countdowns cleared, as of the last turn, and whether
    /// the switch was still held (the wire's flag does not tell held from off).
    seen: Option<(IfInfo, bool)>,
    /// The line last printed, without its countdown.
    said: Option<StateLine>,
    config: u32,
    /// The status word last published to the status sessions (`IfStatus::word`; 0 before the
    /// first), and how often it changed.
    status: u32,
    moved: u32,
}

/// The role's state as the wire names it.
fn wire_state(state: IfaceState) -> u8 {
    match state {
        IfaceState::Absent => if_state::ABSENT,
        IfaceState::Down => if_state::DOWN,
        IfaceState::Acquiring => if_state::ACQUIRING,
        IfaceState::Unverified => if_state::UNVERIFIED,
        IfaceState::Bound => if_state::BOUND,
    }
}

/// Whole seconds from `now` to `at` (0 once it passed).
fn seconds_to(at: u64, now: u64) -> u32 {
    u32::try_from(at.saturating_sub(now) / NS_PER_S).unwrap_or(NO_TIME - 1)
}

impl<K: Sys> Stack<K> {
    /// `nic`'s level at `now`.
    pub(crate) fn if_info_now(&self, nic: NicId, now: u64) -> IfInfo {
        let device = self.engine.device(nic);
        let port = &self.ports[nic.idx()];
        let mut info = IfInfo {
            link: device.map_or(0, |d| d.link()),
            mac: device.map_or([0; 6], |d| d.mac()),
            state: wire_state(self.iface_state(nic)),
            ifindex: nic.index(),
            ifaces: MAX_IFACES as u8,
            medium: if port.device.bound != 0 { wire_medium(nic) } else { medium::NOT_SAID },
            config: port.level.config,
            t1_s: NO_TIME,
            expiry_s: NO_TIME,
            flags: if self.admin(nic) == Admin::On { 0 } else { IF_ADMIN_DOWN },
            ..IfInfo::default()
        };
        let Some(addr) = self.engine.addr(nic) else { return info };
        info.prefix = addr.prefix;
        info.flags |= IF_CONFIGURED
            | if addr.leased { IF_LEASED } else { 0 }
            | if addr.gateway.is_some() { IF_GATEWAY } else { 0 };
        info.addr = addr.addr;
        info.gateway = addr.gateway.unwrap_or([0; 4]);
        info.dns = addr.dns;
        info.ntp = addr.ntp;
        match self.engine.lease(nic) {
            // The unit possesses the lease: the acknowledgement's own times.
            Some(lease) => {
                info.lease_server = lease.server;
                info.expiry_s = seconds_to(lease.expires_ns, now);
                if let (Some(lease_s), Some(t1_s)) = (lease.lease_s, lease.t1_s) {
                    let acked = lease.expires_ns.saturating_sub(u64::from(lease_s) * NS_PER_S);
                    info.t1_s = seconds_to(acked + u64::from(t1_s) * NS_PER_S, now);
                }
            }
            // Parked or asking again: the role owns the expiry, nobody renews.
            None => {
                if let Some(at) = self.held_expiry(nic) {
                    info.expiry_s = seconds_to(at, now);
                }
            }
        }
        info
    }

    /// One `LINK` edge for every full session: the state after it, the link word, the interface.
    pub(crate) fn push_link(&mut self, nic: NicId) {
        let flags = wire_state(self.iface_state(nic));
        let a = self.engine.device(nic).map_or(0, |d| d.link());
        let b = u32::from(nic.index());
        for session in self.sessions.iter_mut().filter(|s| s.kind() == Kind::Full) {
            session.events.push(Event { kind: event::LINK, flags, sock: SESSION_SOCK, a, b });
        }
    }

    /// `nic` as a status session hears it: there or not, in use on a link that is up or not,
    /// with an address in use or not, and the medium. Nothing of it names the machine or the
    /// network.
    fn status_now(&self, nic: NicId) -> IfStatus {
        let present = self.ports[nic.idx()].device.bound != 0;
        let carrier = self.engine.device(nic).is_some_and(|d| d.link() & LINK_UP != 0);
        let link = present && carrier && self.iface_state(nic).up();
        IfStatus {
            ifindex: nic.index(),
            present,
            link,
            addressed: link && self.engine.addr(nic).is_some(),
            medium: if present { wire_medium(nic) } else { medium::NOT_SAID },
        }
    }

    /// `nic`'s `STATUS` event as last published ([`Self::publish_status`] first).
    pub(crate) fn status_event(&self, nic: NicId) -> Event {
        let level = &self.ports[nic.idx()].level;
        Event { kind: event::STATUS, flags: 0, sock: SESSION_SOCK, a: level.status, b: level.moved }
    }

    /// One `STATUS` event for every status session per interface whose status word changed
    /// since it was last published. A full session never hears it.
    pub(crate) fn publish_status(&mut self) {
        for nic in NicId::ALL {
            let word = self.status_now(nic).word();
            let level = &mut self.ports[nic.idx()].level;
            if level.status == word {
                continue;
            }
            level.status = word;
            level.moved = level.moved.wrapping_add(1);
            let event = self.status_event(nic);
            for session in self.sessions.iter_mut().filter(|s| s.kind() == Kind::Status) {
                session.events.push(event);
            }
        }
    }

    /// The turn's tail: an interface's counter moves when its level did, and the console hears it
    /// once per level it can tell apart. The radio is silent until it has a device.
    pub(crate) fn publish_levels(&mut self, now: u64) {
        for nic in NicId::ALL {
            if nic == CABLE || self.ports[nic.idx()].device.bound != 0 {
                self.publish_level(nic, now);
            }
        }
    }

    fn publish_level(&mut self, nic: NicId, now: u64) {
        let info = self.if_info_now(nic, now);
        let seen = IfInfo { config: 0, t1_s: NO_TIME, expiry_s: NO_TIME, ..info };
        let held = self.admin(nic) == Admin::Held;
        let level = &mut self.ports[nic.idx()].level;
        if level.seen == Some((seen, held)) {
            return;
        }
        level.seen = Some((seen, held));
        level.config = level.config.wrapping_add(1);
        let line = info.state_line(held);
        let class = StateLine { lease_s: None, ..line };
        if level.said != Some(class) {
            level.said = Some(class);
            self.sys.line(&alloc::format!("{line}"));
        }
    }
}
