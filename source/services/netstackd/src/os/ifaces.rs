// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the interfaces the stack serves (RFC-0137): one per medium — interface 0 is the
//! cable, interface 1 the radio — each with its device, its configuration role, its level and its
//! lines ([`Port`]). Here is what concerns them together: which driver's device is which
//! interface, which one leads (everything without a nearer way, name queries), and what happens
//! to the flows of an interface that is down once another one leads. The radio's device also
//! holds its driver's desk (RFC-0105 §1 frame `DESK`): custody is `set_desk`, here.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (`net: default route …` is read by the run-log tools)
//! TEST_COVERAGE: `tests/contract/two_ifaces.rs`, `tests/contract/attach.rs` (the bounds),
//!   `tests/contract/radio.rs` (the desk: one owner, closed once, every change raises `LINK`)
//!
//! INVARIANTS:
//! - The desk is one capability the stack relays and never uses: `set_desk` is its only writer,
//!   `desk` its only reader; the old one is closed once, the held one is only ever cloned.
//! - A desk generation is never 0 and moves on every change, so it names one capability.
//! - The leader is the first interface, cable before radio, that is `Bound` and has a gateway. No
//!   timer decides it; it is read again in every turn, before a client hears of the change.
//! - Flows end only on an interface that is DOWN while another one leads, once per such moment.
//!   A cable that comes back leads again; what runs over the radio lives on.
//! - Strangers connect in by the cable alone ([`INBOUND`]): a new medium starts closed.
//! - The cable's lines are contracts and carry no index; every other interface's carry ` if=<n>`.

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{event, tcp as word};
use nexus_net::wire::{medium, status};
use nexus_net_os::dhcp::AddrState;
use nexus_net_os::engine::{NicId, Routes, TcpRef, Which, MAX_NICS};
use nexus_service_topology::{net_medium, NetMedium, ServiceId};

use super::address::Role;
use super::events::ev;
use super::level::Level;
use super::state::{Cap, Session, Sock, Stack, Sys};

/// The interfaces the stack serves.
pub(crate) const MAX_IFACES: usize = MAX_NICS;
/// The interface of a device on a cable, and of one on the radio.
pub const CABLE: NicId = NicId::ALL[0];
pub const RADIO: NicId = NicId::ALL[1];
const _: () = assert!(MAX_IFACES == 2, "one interface per medium");

/// The interfaces strangers may connect in by (the ingress policy names the medium).
pub(crate) const INBOUND: &[NicId] = &[CABLE];

/// The settings key of each interface's switch, by its index.
pub(crate) const SWITCH_KEYS: [&str; MAX_IFACES] = ["net.ethernet", "net.wlan"];

/// The interface `driver`'s device is.
pub(crate) fn iface_of(driver: ServiceId) -> Option<NicId> {
    Some(match net_medium(driver)? {
        NetMedium::Cable => CABLE,
        NetMedium::Radio => RADIO,
    })
}

/// The medium of `nic` as the wire names it.
pub(crate) fn wire_medium(nic: NicId) -> u8 {
    if nic == RADIO {
        medium::WLAN
    } else {
        medium::ETHERNET
    }
}

/// The device as the stack knows it: whose it is, whether one is there, how to wake its driver.
#[derive(Default)]
pub(crate) struct Device {
    /// The driver whose `ATTACH` was taken first (0 = none yet): from then on the only sender
    /// accepted for this interface — its restart re-attaches, another driver is refused.
    pub bound: u64,
    pub attached: bool,
    /// The SEND half of the driver's `RING_NOTIFY`.
    pub doorbell: Option<Cap>,
    /// The SEND half of the driver's own request endpoint (the radio's only), and the number of
    /// its change. Private: [`Stack::set_desk`] writes them, [`Stack::desk`] reads them.
    desk: Option<Cap>,
    desk_gen: u32,
}

/// One interface.
#[derive(Default)]
pub(crate) struct Port {
    pub device: Device,
    /// Its configuration role (`address`): its state, the held address, its switch.
    pub role: Role,
    /// What the stack last reported of it (`level`): the counter, the line said.
    pub level: Level,
    /// Its link marker was written.
    pub iface_ok: bool,
    /// An address applied before the link marker was written: its lines follow that marker.
    pub address_due: Option<AddrState>,
    /// It is down, another one leads, and its flows were ended for it.
    yielded: bool,
}

impl<K: Sys> Stack<K> {
    /// A line about `nic`. The cable's are said as they are; another interface's name it, and
    /// one that never had a device says nothing.
    pub(crate) fn say(&mut self, nic: NicId, text: &str) {
        if nic == CABLE {
            self.sys.line(text);
        } else if self.ports[nic.idx()].device.bound != 0 {
            self.sys.line(&alloc::format!("{text} if={}", nic.index()));
        }
    }

    /// The desk of `nic`'s driver changes hands — the ONE place it does. What was held is
    /// closed once, the generation moves on (never to 0) and every session hears `LINK`, so a
    /// client asks `RADIO` again. Nothing held and nothing given: nothing happens.
    pub(crate) fn set_desk(&mut self, nic: NicId, desk: Option<Cap>) {
        let device = &mut self.ports[nic.idx()].device;
        let old = core::mem::replace(&mut device.desk, desk);
        if old.is_none() && desk.is_none() {
            return;
        }
        // Also when the desk goes: a generation never names two capabilities.
        device.desk_gen = device.desk_gen.checked_add(1).unwrap_or(1);
        let generation = device.desk_gen;
        if let Some(old) = old {
            self.sys.close(old);
        }
        if desk.is_some() {
            self.sys.witness(&alloc::format!("netstackd: radio desk (gen={generation})"));
        }
        self.push_link(nic);
    }

    /// The desk held for `nic` and its generation. The capability stays the stack's: a caller
    /// clones it, never moves or closes it.
    pub fn desk(&self, nic: NicId) -> Option<(u32, Cap)> {
        let device = &self.ports[nic.idx()].device;
        device.desk.map(|cap| (device.desk_gen, cap))
    }

    /// The interface everything without a nearer way leaves by.
    pub fn default_iface(&self) -> NicId {
        self.engine.default_nic()
    }

    /// Reads the roles, tells the engine, and ends the flows of an interface that is down while
    /// another one leads.
    pub(crate) fn settle_routes(&mut self) {
        let up = NicId::ALL.map(|n| self.iface_state(n).up());
        let leads = |n: &NicId| {
            self.iface_state(*n).bound()
                && self.engine.addr(*n).is_some_and(|a| a.gateway.is_some())
        };
        let default = NicId::ALL.into_iter().find(leads);
        self.engine.set_routes(Routes { up, default });
        let Some(leader) = default else {
            // Nobody has a better way: what waits for its link goes on waiting.
            self.ports.iter_mut().for_each(|p| p.yielded = false);
            return;
        };
        if self.led_by.replace(leader) != default {
            let medium = nexus_net::wire::medium_name(wire_medium(leader));
            let index = leader.index();
            self.sys.line(&alloc::format!("net: default route if={index} medium={medium}"));
        }
        for nic in NicId::ALL {
            let yields = !up[nic.idx()] && nic != leader;
            let before = core::mem::replace(&mut self.ports[nic.idx()].yielded, yields);
            if yields && !before {
                self.reset_tcp(|r, _| r.which == Which::Nic(nic));
                self.again |= self.engine.resolve_abandon(nic);
            }
        }
    }

    /// Resets every connection `hit` names (by its socket and its local address) and tells its
    /// owner with `ERROR`; an established backlog place is reset, its listener stays.
    pub(crate) fn reset_tcp(&mut self, hit: impl Fn(TcpRef, Option<[u8; 4]>) -> bool) {
        let Self { sessions, engine, again, .. } = self;
        let code = u32::from(status::IO);
        for session in sessions.iter_mut() {
            let Session { socks, events, .. } = session;
            for entry in socks.iter_mut().flatten() {
                match &mut entry.sock {
                    Sock::Tcp(tcp) => {
                        let local = engine.tcp_endpoints(tcp.r).map(|(local, _)| local.ip);
                        if tcp.phase.done || !hit(tcp.r, local) {
                            continue;
                        }
                        tcp.phase.done = true;
                        tcp.give_up_at = None;
                        let _ = engine.tcp_abort(tcp.r);
                        if let Some(object) = engine.tcp_object(tcp.r) {
                            object.header().store32(word::ERROR, code);
                        }
                        events.push(ev(event::ERROR, entry.handle, code, 0));
                        *again = true;
                    }
                    Sock::Listener(listener) => {
                        for place in listener.places.iter().filter(|p| p.phase.established) {
                            let local = engine.tcp_endpoints(place.r).map(|(local, _)| local.ip);
                            if !place.phase.done && hit(place.r, local) {
                                let _ = engine.tcp_abort(place.r);
                                *again = true;
                            }
                        }
                    }
                    Sock::Udp(_) => {}
                }
            }
        }
    }
}
