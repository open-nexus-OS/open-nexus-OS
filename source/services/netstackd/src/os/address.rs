// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an interface's configuration role, one per interface (`ifaces::Port`) (RFC-0105 §2 "the interface and its
//! configuration", "Timers"; ADR-0026's matrix, `docs/network/address-matrix.md`). It owns
//! the address profile — a DECLARED table MAC → static address for the 2-VM harness's two
//! nodes, DHCP for every other MAC, no fallback by deadline —, the interface's state, and the
//! DHCP unit's switch: the unit (`nexus_net_os::dhcp`) never looks at the link. Inputs: the
//! driver's link word (one load per turn), `ATTACH`, a doorbell that fails, the unit's
//! results, and ONE deadline of its own.
//!
//! | state | meaning | the address |
//! |---|---|---|
//! | `Absent` | no device, or its driver is gone | a held one stays applied |
//! | `Down` | attached, link bit0 = 0 | as above |
//! | `Acquiring` | up, nothing held: DHCP runs | none |
//! | `Unverified` | up on a new generation or object, a lease held: DHCP asks again | the held one |
//! | `Bound` | up, confirmed here (static: at once) | in use |
//!
//! | input | the DHCP unit | `ADDR` cause | lines |
//! |---|---|---|---|
//! | up edge, another generation while up, first up of a new object | ONE resume | 5 if a lease is held and was not doubted yet | `net: link up` (not the boot's first) |
//! | down edge | ONE park | 5 if an address is held | `net: link down` |
//! | the doorbell fails, the ring broke, a new object arrives | ONE park if it ran | as down | `net: link down (driver gone)` / `net: link down` |
//! | lease, nothing held | — | 1 | the bound lines |
//! | lease = the held one | — | 3 | `net: lease revalidated <ip>/<p>` (after a resume; a renewal is silent) |
//! | another lease | — | 2, TCP sockets on the old address get `ERROR` | `net: lease ended (changed)`, the bound lines |
//! | NAK, expiry | — | 4 | `net: address lost`, `net: lease ended (nak\|expired)` |
//!
//! Every input of the first three rows, and an attach, also raises `LINK` for every session
//! (`level::push_link`, amendment 2026-12-17): the edge a client hears when no address is held.
//!
//! An interface's switch ([`Admin`], the settings keys `net.ethernet` and `net.wlan`):
//! while it is not `On` the link word reads as down — the down row above, said as `net: admin
//! down` — and the device is closed for traffic (`PhyRing::set_closed`). `Held` is the start
//! of a stack whose settings watch is registered: it sends nothing before the key's first value.
//!
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (the marker strings are contracts)
//! TEST_COVERAGE: `tests/contract/link.rs` (the flaps, the missed flap, no cable, the expiries,
//!   NAK, the driver's restart), `tests/contract/attach.rs` (the profile per MAC, the lines)
//!
//! INVARIANTS:
//! - Every up edge, every other generation and every new object is exactly ONE resume; every
//!   down and every lost device exactly ONE park (`acted` is the up+generation byte the unit
//!   was last resumed for; a new object clears it).
//! - A held lease's expiry has ONE owner: the library while the unit possesses the lease
//!   (`Engine::lease`), this role otherwise (`lease_deadlines`, folded into the stack's
//!   own give-ups — the one `Protocol` deadline). Link down and nothing held = no deadline.
//! - The address is removed by expiry, NAK or another lease — never by a flap, a park, a
//!   resume, the driver's death or the switch.
//! - The switch is the SAME down path: off while up is that ONE park, off with the cable out
//!   none, and no resume while it is not `On`. While not `On` the library is handed no frame
//!   and none of its frames reaches the ring.

use nexus_driverkit::netring::LINK_UP;
use nexus_net::layout::{addr_cause, event, Event, SESSION_SOCK};
use nexus_net_os::dhcp::{AddrChange, AddrProfile, AddrState, Lease};
use nexus_net_os::engine::{addr_words, NicId};

use super::ifaces::SWITCH_KEYS;
use super::observability;
use super::state::{Kind, Stack, Sys};

/// The name the static profile's marker carries.
pub const PROFILE: &str = "os2vm";

/// The link word's part the role acts on: bit0 up, bits 1..=7 the link generation.
const LINK_KEY: u32 = 0xFF;

/// A node of the 2-VM harness: its NIC and the address it is declared to hold.
struct Node {
    mac: [u8; 6],
    addr: [u8; 4],
    prefix: u8,
}

/// `tools/os2vm.sh` starts node A and node B with these MACs (`A_MAC`, `B_MAC`); the harness's
/// wire has no DHCP server and no gateway.
const NODES: &[Node] = &[
    Node { mac: [0x52, 0x54, 0x00, 0x12, 0x34, 0x0a], addr: [10, 42, 0, 10], prefix: 24 },
    Node { mac: [0x52, 0x54, 0x00, 0x12, 0x34, 0x0b], addr: [10, 42, 0, 11], prefix: 24 },
];

/// The address profile of the NIC with `mac`.
pub fn profile_for(mac: [u8; 6]) -> AddrProfile {
    match NODES.iter().find(|n| n.mac == mac) {
        Some(n) => AddrProfile::Static { addr: n.addr, prefix: n.prefix, gateway: None },
        None => AddrProfile::Dhcp,
    }
}

/// The interface's state (RFC-0105 §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IfaceState {
    #[default]
    Absent,
    Down,
    Acquiring,
    Unverified,
    Bound,
}

impl IfaceState {
    /// The link is up: the DHCP unit of a DHCP profile runs.
    pub(crate) fn up(self) -> bool {
        matches!(self, IfaceState::Acquiring | IfaceState::Unverified | IfaceState::Bound)
    }

    /// The address is confirmed on this link.
    pub(crate) fn bound(self) -> bool {
        self == IfaceState::Bound
    }
}

/// An interface's switch as the settings say it (`net.ethernet`, `net.wlan`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Admin {
    /// The settings watch is registered and has not said a value yet: off until it does.
    Held,
    #[default]
    On,
    Off,
}

/// The address the interface holds.
#[derive(Clone, Copy)]
struct Held {
    state: AddrState,
    /// When a lease ends on the boot clock (`None` = a declared address).
    expires_ns: Option<u64>,
}

/// One interface's role.
#[derive(Default)]
pub(crate) struct Role {
    state: IfaceState,
    profile: Option<AddrProfile>,
    held: Option<Held>,
    /// The up + generation byte of the link word the unit was last resumed for; `None` = a
    /// new object, whose first up is a resume whatever it says.
    acted: Option<u32>,
    /// An up was acted on before: every later one is said (`net: link up`).
    seen_up: bool,
    /// `ADDR` cause 5 was raised and no other cause since.
    doubted: bool,
    admin: Admin,
    /// The switch moved and no session heard a `LINK` for it yet.
    admin_edge: bool,
    /// Values of the key that were neither `on` nor `off`.
    admin_refused: u32,
}

impl<K: Sys> Stack<K> {
    fn role(&mut self, nic: NicId) -> &mut Role {
        &mut self.ports[nic.idx()].role
    }

    /// `nic`'s state now.
    pub fn iface_state(&self, nic: NicId) -> IfaceState {
        self.ports[nic.idx()].role.state
    }

    /// The cause a session opened now hears with `nic`'s address level.
    pub(crate) fn addr_cause_now(&self, nic: NicId) -> u8 {
        if self.ports[nic.idx()].role.doubted {
            addr_cause::UNVERIFIED
        } else {
            addr_cause::BOUND
        }
    }

    /// `nic`'s switch now.
    pub fn admin(&self, nic: NicId) -> Admin {
        self.ports[nic.idx()].role.admin
    }

    /// Values of the switch's key that were refused (neither `on` nor `off`).
    pub fn admin_refused(&self, nic: NicId) -> u32 {
        self.ports[nic.idx()].role.admin_refused
    }

    /// The service's start: with the settings watch registered an interface is held until
    /// its key's first value (a switched-off interface sends no DISCOVER at boot); without
    /// settings it is on.
    pub fn admin_start(&mut self, nic: NicId, watched: bool) {
        if watched {
            self.role(nic).admin = Admin::Held;
            self.say(nic, "net: admin held (settings)");
        } else {
            self.role(nic).admin = Admin::On;
            self.say(nic, "net: admin up (no settings)");
        }
    }

    /// A value of a settings key: the switch of the interface it names, if it names one.
    pub fn on_setting(&mut self, key: &str, value: &str) {
        let named = |n: &NicId| SWITCH_KEYS[n.idx()] == key;
        if let Some(nic) = NicId::ALL.into_iter().find(named) {
            self.admin_set(nic, value);
        }
    }

    /// A value of `nic`'s switch. The next turn's [`Self::watch_link`] acts on it: off is
    /// the down path, on the next up — ONE resume whatever the generation says.
    pub fn admin_set(&mut self, nic: NicId, value: &str) {
        let to = match value {
            "on" => Admin::On,
            "off" => Admin::Off,
            _ => {
                let role = self.role(nic);
                role.admin_refused = role.admin_refused.saturating_add(1);
                self.say(nic, "net: admin value refused");
                return;
            }
        };
        let role = self.role(nic);
        if core::mem::replace(&mut role.admin, to) == to {
            return;
        }
        role.admin_edge = true;
        if to == Admin::On {
            role.acted = None;
            self.say(nic, "net: admin up");
        } else {
            self.say(nic, "net: admin down");
        }
    }

    /// `ATTACH` took a device object with `profile`: its link word is a new baseline.
    pub(crate) fn iface_attached(&mut self, nic: NicId, profile: AddrProfile) {
        let role = self.role(nic);
        role.profile = Some(profile);
        role.acted = None;
        let on = role.admin == Admin::On;
        if let Some(device) = self.engine.device(nic) {
            device.set_closed(!on);
        }
        let role = self.role(nic);
        if role.state == IfaceState::Absent {
            role.state = IfaceState::Down;
            self.push_link(nic);
        }
    }

    /// When a held lease ends on the boot clock (`None` = nothing held, or a declared address).
    pub(crate) fn held_expiry(&self, nic: NicId) -> Option<u64> {
        self.ports[nic.idx()].role.held?.expires_ns
    }

    /// The device is gone (the doorbell failed, a new object replaces it): `Absent`, the unit
    /// parked, address and sockets kept.
    pub(crate) fn iface_gone(&mut self, nic: NicId) {
        if self.iface_state(nic) != IfaceState::Absent {
            self.iface_stop(nic, IfaceState::Absent);
            self.say(nic, "net: link down (driver gone)");
        }
    }

    /// The device broke its ring and was closed (said by the caller's own line).
    pub(crate) fn iface_closed(&mut self, nic: NicId) {
        if self.iface_stop(nic, IfaceState::Absent) {
            self.say(nic, "net: link down");
        }
    }

    /// Leaves the up states: ONE park of the unit, cause 5 for a held address, and `LINK` for
    /// the state that changed. `true` = the link was up.
    fn iface_stop(&mut self, nic: NicId, to: IfaceState) -> bool {
        let before = core::mem::replace(&mut self.role(nic).state, to);
        let was_up = before.up();
        if was_up {
            self.engine.dhcp_park(nic);
            self.doubt(nic);
        }
        if before != to {
            self.push_link(nic);
        }
        was_up
    }

    /// The link words, once per turn, before the engine's turn: a resumed unit's DISCOVER
    /// leaves with this turn.
    pub(crate) fn watch_links(&mut self, now: u64) {
        for nic in NicId::ALL {
            self.watch_link(nic, now);
        }
    }

    fn watch_link(&mut self, nic: NicId, now: u64) {
        if !self.ports[nic.idx()].device.attached {
            return;
        }
        let on = self.admin(nic) == Admin::On;
        let Some(link) = self.engine.device(nic).map(|d| {
            d.set_closed(!on);
            d.link()
        }) else {
            return;
        };
        // The switch moved: every session hears ONE `LINK` for it, the state's own if the
        // state moves with it.
        let edge = core::mem::take(&mut self.role(nic).admin_edge);
        if link & LINK_UP == 0 || !on {
            let stays = self.iface_state(nic) == IfaceState::Down;
            // Switched off says its own line (`admin_set`); the path is the link's.
            if self.iface_stop(nic, IfaceState::Down) && on {
                self.say(nic, "net: link down");
            }
            if edge && stays {
                self.push_link(nic);
            }
            return;
        }
        let key = link & LINK_KEY;
        let role = self.role(nic);
        if role.state.up() && role.acted == Some(key) {
            return;
        }
        // An up edge, another generation while up (a flap between two turns, a roam), or the
        // first up of a new object: the network is asked, once.
        role.acted = Some(key);
        let again = core::mem::replace(&mut role.seen_up, true);
        let (profile, held, doubted) = (role.profile, role.held, role.doubted);
        // A station's address is per network: the first frame on this link carries it.
        self.engine.follow_mac(nic);
        if again {
            self.say(nic, "net: link up");
        }
        // The `net-lease` chain's first hop: every up the network is asked on.
        self.say(nic, &alloc::format!("netstackd: chain N1 link up t_us={}", now / 1000));
        if profile == Some(AddrProfile::Dhcp) {
            self.engine.dhcp_resume(nic, now);
            if held.is_some() {
                self.role(nic).state = IfaceState::Unverified;
                self.doubt(nic);
            } else {
                self.role(nic).state = IfaceState::Acquiring;
            }
        } else {
            // A declared address needs nobody's confirmation.
            self.role(nic).state = IfaceState::Bound;
            if let (true, Some(held)) = (doubted, held) {
                self.push_addr(nic, &held.state, true, addr_cause::REFRESHED);
            }
        }
        self.push_link(nic);
    }

    /// A held address is no longer confirmed: cause 5, once.
    fn doubt(&mut self, nic: NicId) {
        let role = self.role(nic);
        if let (false, Some(held)) = (role.doubted, role.held) {
            self.push_addr(nic, &held.state, true, addr_cause::UNVERIFIED);
            self.role(nic).doubted = true;
        }
    }

    /// The roles' ONE deadline: the earlier of theirs.
    pub(crate) fn lease_deadlines(&mut self, now: u64) -> Option<u64> {
        NicId::ALL.into_iter().filter_map(|nic| self.lease_deadline(nic, now)).min()
    }

    /// The role's ONE deadline: the expiry of a held lease the unit does not possess (parked,
    /// or asking again). At the expiry the address is removed here. `None` while the library
    /// holds the lease's timers, for a declared address and with nothing held.
    fn lease_deadline(&mut self, nic: NicId, now: u64) -> Option<u64> {
        let at = self.held_expiry(nic)?;
        if self.engine.lease(nic).is_some() {
            return None;
        }
        if at > now {
            return Some(at);
        }
        match self.engine.addr_expire(nic) {
            Some(old) => self.address_ended(nic, old, "expired"),
            None => self.role(nic).held = None,
        }
        None
    }

    /// What the address unit made of the address: the cause, the lines (after the address is
    /// applied — the engine raises this only then) and `ADDR` for every session.
    pub(crate) fn on_addr(&mut self, nic: NicId, change: AddrChange) {
        match change {
            AddrChange::Static(state) => {
                let held = Held { state, expires_ns: None };
                let known = self.role(nic).held.replace(held).is_some_and(|h| h.state == state);
                if !known {
                    self.announce(nic, &state);
                    self.push_addr(nic, &state, true, addr_cause::BOUND);
                }
            }
            AddrChange::Lease(lease) => self.on_lease(nic, lease),
            AddrChange::Nak(old) => self.address_ended(nic, old, "nak"),
            AddrChange::Expired(old) => self.address_ended(nic, old, "expired"),
        }
    }

    fn on_lease(&mut self, nic: NicId, lease: Lease) {
        let state = lease.state;
        let held = Held { state, expires_ns: Some(lease.expires_ns) };
        let role = self.role(nic);
        let revalidated = role.state == IfaceState::Unverified;
        if role.state.up() {
            role.state = IfaceState::Bound;
        }
        let cause = match role.held.replace(held) {
            None => {
                self.announce(nic, &state);
                addr_cause::BOUND
            }
            // The same network: sockets never notice.
            Some(old) if (old.state.addr, old.state.prefix) == (state.addr, state.prefix) => {
                if revalidated {
                    self.say(nic, &observability::lease_revalidated(state.addr, state.prefix));
                }
                addr_cause::REFRESHED
            }
            Some(old) => {
                self.say(nic, &observability::lease_ended("changed"));
                self.announce(nic, &state);
                // Another lease: every connection from the old address ends.
                self.reset_tcp(|_, local| local == Some(old.state.addr));
                addr_cause::CHANGED
            }
        };
        self.push_addr(nic, &state, true, cause);
    }

    /// The address left the interface (expiry or NAK).
    fn address_ended(&mut self, nic: NicId, old: AddrState, why: &str) {
        self.ports[nic.idx()].address_due = None;
        let role = self.role(nic);
        role.held = None;
        if role.state.up() {
            role.state = IfaceState::Acquiring;
        }
        self.say(nic, "net: address lost");
        self.say(nic, &observability::lease_ended(why));
        self.push_addr(nic, &old, false, addr_cause::LOST);
    }

    /// One `ADDR` edge for every full session (a status session never hears an address); any
    /// cause answers a doubt.
    fn push_addr(&mut self, nic: NicId, state: &AddrState, up: bool, cause: u8) {
        self.role(nic).doubted = false;
        let (a, b) = addr_words(nic, state, up);
        for session in self.sessions.iter_mut().filter(|s| s.kind() == Kind::Full) {
            let event = Event { kind: event::ADDR, flags: cause, sock: SESSION_SOCK, a, b };
            session.events.push(event);
        }
    }

    /// The address markers of a new address — after the link marker, in every boot the same
    /// order (a declared address is applied at attach, before the driver's doorbell arrived).
    fn announce(&mut self, nic: NicId, state: &AddrState) {
        let port = &mut self.ports[nic.idx()];
        if port.iface_ok {
            self.address_lines(nic, state);
        } else {
            port.address_due = Some(*state);
        }
    }

    /// The address markers of an address the interface carries.
    pub(crate) fn address_lines(&mut self, nic: NicId, state: &AddrState) {
        let line = if state.leased {
            observability::dhcp_bound(state.addr, state.prefix, state.gateway)
        } else {
            observability::static_address(state.addr, state.prefix, PROFILE)
        };
        self.say(nic, &line);
        self.say(nic, &observability::iface_up(state.addr));
        if !self.marks.settled {
            self.marks.settled = true;
            self.sys.settled();
        }
    }
}
