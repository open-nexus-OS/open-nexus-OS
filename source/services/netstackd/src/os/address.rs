// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the interface's configuration role (RFC-0105 §2 "the interface and its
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
//! The interface's switch ([`Admin`], the settings key `net.ethernet`, amendment 2026-12-17):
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
//!   (`Engine::lease`), this role otherwise ([`Stack::lease_deadline`], folded into the stack's
//!   own give-ups — the one `Protocol` deadline). Link down and nothing held = no deadline.
//! - The address is removed by expiry, NAK or another lease — never by a flap, a park, a
//!   resume, the driver's death or the switch.
//! - The switch is the SAME down path: off while up is that ONE park, off with the cable out
//!   none, and no resume while it is not `On`. While not `On` the library is handed no frame
//!   and none of its frames reaches the ring.

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::LINK_UP;
use nexus_net::layout::{addr_cause, event, tcp as word, Event, SESSION_SOCK};
use nexus_net::wire::status;
use nexus_net_os::dhcp::{AddrChange, AddrProfile, AddrState, Lease};
use nexus_net_os::engine::{addr_words, Engine, TcpRef};

use super::events::ev;
use super::observability;
use super::state::{endpoints, Session, Sock, Stack, Sys};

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
    fn up(self) -> bool {
        matches!(self, IfaceState::Acquiring | IfaceState::Unverified | IfaceState::Bound)
    }
}

/// The interface's switch as the settings say it (`net.ethernet`).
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

/// The role's own state (one interface: `MAX_IFACES`).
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
    /// Sockets were reset here: their RST leaves with one more turn.
    again: bool,
    admin: Admin,
    /// The switch moved and no session heard a `LINK` for it yet.
    admin_edge: bool,
    /// Values of the key that were neither `on` nor `off`.
    admin_refused: u32,
}

impl<K: Sys> Stack<K> {
    /// The interface's state now.
    pub fn iface_state(&self) -> IfaceState {
        self.iface.state
    }

    /// The cause a session opened now hears with the address level.
    pub(crate) fn addr_cause_now(&self) -> u8 {
        if self.iface.doubted {
            addr_cause::UNVERIFIED
        } else {
            addr_cause::BOUND
        }
    }

    /// The interface's switch now.
    pub fn admin(&self) -> Admin {
        self.iface.admin
    }

    /// Values of the switch's key that were refused (neither `on` nor `off`).
    pub fn admin_refused(&self) -> u32 {
        self.iface.admin_refused
    }

    /// The service's start: with the settings watch registered the interface is held until
    /// the key's first value (a switched-off interface sends no DISCOVER at boot); without
    /// settings it is on.
    pub fn admin_start(&mut self, watched: bool) {
        if watched {
            self.iface.admin = Admin::Held;
            self.sys.line("net: admin held (settings)");
        } else {
            self.iface.admin = Admin::On;
            self.sys.line("net: admin up (no settings)");
        }
    }

    /// A value of the settings key. The next turn's [`Self::watch_link`] acts on it: off is
    /// the down path, on the next up — ONE resume whatever the generation says.
    pub fn admin_set(&mut self, value: &str) {
        let to = match value {
            "on" => Admin::On,
            "off" => Admin::Off,
            _ => {
                self.iface.admin_refused = self.iface.admin_refused.saturating_add(1);
                self.sys.line("net: admin value refused");
                return;
            }
        };
        if core::mem::replace(&mut self.iface.admin, to) == to {
            return;
        }
        self.iface.admin_edge = true;
        if to == Admin::On {
            self.iface.acted = None;
            self.sys.line("net: admin up");
        } else {
            self.sys.line("net: admin down");
        }
    }

    /// `ATTACH` took a device object with `profile`: its link word is a new baseline.
    pub(crate) fn iface_attached(&mut self, profile: AddrProfile) {
        self.iface.profile = Some(profile);
        self.iface.acted = None;
        if self.iface.state == IfaceState::Absent {
            self.iface.state = IfaceState::Down;
            self.push_link();
        }
    }

    /// When a held lease ends on the boot clock (`None` = nothing held, or a declared address).
    pub(crate) fn held_expiry(&self) -> Option<u64> {
        self.iface.held?.expires_ns
    }

    /// The device is gone (the doorbell failed, a new object replaces it): `Absent`, the unit
    /// parked, address and sockets kept.
    pub(crate) fn iface_gone(&mut self) {
        if self.iface.state != IfaceState::Absent {
            self.iface_stop(IfaceState::Absent);
            self.sys.line("net: link down (driver gone)");
        }
    }

    /// The device broke its ring and was closed (said by the caller's own line).
    pub(crate) fn iface_closed(&mut self) {
        if self.iface_stop(IfaceState::Absent) {
            self.sys.line("net: link down");
        }
    }

    /// Leaves the up states: ONE park of the unit, cause 5 for a held address, and `LINK` for
    /// the state that changed. `true` = the link was up.
    fn iface_stop(&mut self, to: IfaceState) -> bool {
        let was_up = self.iface.state.up();
        let moved = self.iface.state != to;
        self.iface.state = to;
        if was_up {
            self.engine.dhcp_park();
            self.doubt();
        }
        if moved {
            self.push_link();
        }
        was_up
    }

    /// The link word, once per turn, before the engine's turn: a resumed unit's DISCOVER
    /// leaves with this turn.
    pub(crate) fn watch_link(&mut self, now: u64) {
        if !self.device.attached {
            return;
        }
        let on = self.iface.admin == Admin::On;
        let Some(link) = self.engine.device().map(|d| {
            d.set_closed(!on);
            d.link()
        }) else {
            return;
        };
        // The switch moved: every session hears ONE `LINK` for it, the state's own if the
        // state moves with it.
        let edge = core::mem::take(&mut self.iface.admin_edge);
        if link & LINK_UP == 0 || !on {
            let stays = self.iface.state == IfaceState::Down;
            // Switched off says its own line (`admin_set`); the path is the cable's.
            if self.iface_stop(IfaceState::Down) && on {
                self.sys.line("net: link down");
            }
            if edge && stays {
                self.push_link();
            }
            return;
        }
        let key = link & LINK_KEY;
        if self.iface.state.up() && self.iface.acted == Some(key) {
            return;
        }
        // An up edge, another generation while up (a flap between two turns, a roam), or the
        // first up of a new object: the network is asked, once.
        self.iface.acted = Some(key);
        if core::mem::replace(&mut self.iface.seen_up, true) {
            self.sys.line("net: link up");
        }
        // The `net-lease` chain's first hop: every up the network is asked on.
        self.sys.line(&alloc::format!("netstackd: chain N1 link up t_us={}", now / 1000));
        if self.iface.profile == Some(AddrProfile::Dhcp) {
            self.engine.dhcp_resume(now);
            if self.iface.held.is_some() {
                self.iface.state = IfaceState::Unverified;
                self.doubt();
            } else {
                self.iface.state = IfaceState::Acquiring;
            }
        } else {
            // A declared address needs nobody's confirmation.
            self.iface.state = IfaceState::Bound;
            if let (true, Some(held)) = (self.iface.doubted, self.iface.held) {
                self.push_addr(&held.state, true, addr_cause::REFRESHED);
            }
        }
        self.push_link();
    }

    /// A held address is no longer confirmed: cause 5, once.
    fn doubt(&mut self) {
        if let (false, Some(held)) = (self.iface.doubted, self.iface.held) {
            self.push_addr(&held.state, true, addr_cause::UNVERIFIED);
            self.iface.doubted = true;
        }
    }

    /// The role's ONE deadline: the expiry of a held lease the unit does not possess (parked,
    /// or asking again). At the expiry the address is removed here. `None` while the library
    /// holds the lease's timers, for a declared address and with nothing held.
    pub(crate) fn lease_deadline(&mut self, now: u64) -> Option<u64> {
        let at = self.iface.held?.expires_ns?;
        if self.engine.lease().is_some() {
            return None;
        }
        if at > now {
            return Some(at);
        }
        match self.engine.addr_expire() {
            Some(old) => self.address_ended(old, "expired"),
            None => self.iface.held = None,
        }
        None
    }

    /// `true` once after sockets were reset here: one more turn sends their RST.
    pub(crate) fn take_again(&mut self) -> bool {
        core::mem::take(&mut self.iface.again)
    }

    /// What the address unit made of the address: the cause, the lines (after the address is
    /// applied — the engine raises this only then) and `ADDR` for every session.
    pub(crate) fn on_addr(&mut self, change: AddrChange) {
        match change {
            AddrChange::Static(state) => {
                let known = self.iface.held.is_some_and(|h| h.state == state);
                self.iface.held = Some(Held { state, expires_ns: None });
                if !known {
                    self.announce(&state);
                    self.push_addr(&state, true, addr_cause::BOUND);
                }
            }
            AddrChange::Lease(lease) => self.on_lease(lease),
            AddrChange::Nak(old) => self.address_ended(old, "nak"),
            AddrChange::Expired(old) => self.address_ended(old, "expired"),
        }
    }

    fn on_lease(&mut self, lease: Lease) {
        let state = lease.state;
        let held = Held { state, expires_ns: Some(lease.expires_ns) };
        let revalidated = self.iface.state == IfaceState::Unverified;
        if self.iface.state.up() {
            self.iface.state = IfaceState::Bound;
        }
        let cause = match self.iface.held.replace(held) {
            None => {
                self.announce(&state);
                addr_cause::BOUND
            }
            // The same network: sockets never notice.
            Some(old) if (old.state.addr, old.state.prefix) == (state.addr, state.prefix) => {
                if revalidated {
                    self.sys.line(&observability::lease_revalidated(state.addr, state.prefix));
                }
                addr_cause::REFRESHED
            }
            Some(old) => {
                self.sys.line(&observability::lease_ended("changed"));
                self.announce(&state);
                self.reset_tcp_on(old.state.addr);
                addr_cause::CHANGED
            }
        };
        self.push_addr(&state, true, cause);
    }

    /// The address left the interface (expiry or NAK).
    fn address_ended(&mut self, old: AddrState, why: &str) {
        self.iface.held = None;
        self.marks.address_due = None;
        if self.iface.state.up() {
            self.iface.state = IfaceState::Acquiring;
        }
        self.sys.line("net: address lost");
        self.sys.line(&observability::lease_ended(why));
        self.push_addr(&old, false, addr_cause::LOST);
    }

    /// One `ADDR` edge for every session; any cause answers a doubt.
    fn push_addr(&mut self, state: &AddrState, up: bool, cause: u8) {
        self.iface.doubted = false;
        let (a, b) = addr_words(state, up);
        for session in &mut self.sessions {
            let event = Event { kind: event::ADDR, flags: cause, sock: SESSION_SOCK, a, b };
            session.events.push(event);
        }
    }

    /// The address markers of a new address — after the link marker, in every boot the same
    /// order (a declared address is applied at attach, before the driver's doorbell arrived).
    fn announce(&mut self, state: &AddrState) {
        if self.marks.iface_ok {
            self.address_lines(state);
        } else {
            self.marks.address_due = Some(*state);
        }
    }

    /// The address markers of an address the interface carries.
    pub(crate) fn address_lines(&mut self, state: &AddrState) {
        let line = if state.leased {
            observability::dhcp_bound(state.addr, state.prefix, state.gateway)
        } else {
            observability::static_address(state.addr, state.prefix, PROFILE)
        };
        self.sys.line(&line);
        self.sys.line(&observability::iface_up(state.addr));
        if !self.marks.settled {
            self.marks.settled = true;
            self.sys.settled();
        }
    }

    /// Another lease replaced `old`: every connection from it is reset and its owner hears
    /// `ERROR` (an established backlog place is reset; its listener stays).
    fn reset_tcp_on(&mut self, old: [u8; 4]) {
        let Self { sessions, engine, iface, .. } = self;
        let on_old = |engine: &Engine, r: TcpRef| {
            endpoints(engine, r).is_some_and(|(local, _)| local.ip == old)
        };
        let code = u32::from(status::IO);
        for session in sessions.iter_mut() {
            let Session { socks, events, .. } = session;
            for entry in socks.iter_mut().flatten() {
                match &mut entry.sock {
                    Sock::Tcp(tcp) if !tcp.phase.done && on_old(engine, tcp.r) => {
                        tcp.phase.done = true;
                        tcp.give_up_at = None;
                        let _ = engine.tcp_abort(tcp.r);
                        if let Some(object) = engine.tcp_object(tcp.r) {
                            object.header().store32(word::ERROR, code);
                        }
                        events.push(ev(event::ERROR, entry.handle, code, 0));
                        iface.again = true;
                    }
                    Sock::Listener(listener) => {
                        for place in &listener.places {
                            if place.phase.established
                                && !place.phase.done
                                && on_old(engine, place.r)
                            {
                                let _ = engine.tcp_abort(place.r);
                                iface.again = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
