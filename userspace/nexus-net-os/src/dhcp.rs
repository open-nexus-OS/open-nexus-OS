// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the NIC's address unit (RFC-0105 §2 "the interface and its configuration",
//! "Timers"): the library's DHCPv4 state machine, or a declared static profile when the caller
//! says so — never a fallback by deadline. The unit never looks at the link: the configuration
//! role (netstackd) parks it when the link is down or the driver is gone and resumes it on
//! every up, every link generation and every attach. What a poll made of the address is
//! applied to the NIC at once: the address and the default route. The engine gives `lo` the
//! same address (the hairpin: a stream to the own address runs over `lo`). Each NIC has one unit.
//!
//! | call | the library's socket | the unit's lease | the applied address |
//! |---|---|---|---|
//! | `park` | leaves the engine's set (reset, kept) | given up | stays |
//! | `resume` | (re-)enters the set at DISCOVER | given up | stays |
//! | result `Lease` | in the set, renewing | possessed (T1, T2, expiry are the library's) | the lease's |
//! | result `Nak` / `Expired` | in the set, at DISCOVER | none | removed |
//! | `expire` (the role's) | untouched | must be none | removed |
//!
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through/stack.rs` (a scripted DHCP server; the static profile),
//!   `tests/through/link.rs` (park/resume, NAK, another lease, expiry, the lease times, the
//!   gaps between two requests)
//!
//! INVARIANTS:
//! - Parked = no socket in the engine's set: no frame, no deadline. Started = parked.
//! - A held lease's expiry has ONE owner: the library while the unit possesses the lease
//!   (`lease` is `Some`), the caller otherwise — [`Dhcp::expire`] refuses while it is `Some`.
//! - The address leaves the interfaces by three causes only: the library's expiry or NAK
//!   (`Deconfigured`), another lease (`Configured` applied over it), the caller's `expire`.
//!   `park` and `resume` never touch it.
//! - A lease the library refuses never reaches the interfaces; every change raises one result.
//! - `resume` hides whether the network is asked by DISCOVER or INIT-REBOOT (today: DISCOVER).

use alloc::boxed::Box;
use alloc::vec;

use smoltcp::iface::{Interface, SocketHandle};
use smoltcp::socket::{dhcpv4, Socket};
use smoltcp::time::Duration;
use smoltcp::wire::{IpCidr, Ipv4Address, Ipv4Cidr};

use crate::tcp::Sockets;

pub mod lease;

/// The largest DHCP message an Ethernet frame of the contract's MTU carries (1500 − IP − UDP):
/// every packet the library accepts fits, so its buffer always holds the latest one whole.
const PACKET_MAX: usize = 1472;

/// The gap to the second DISCOVER, and the longest one. The first request on a link that just
/// came up can get lost (measured: an access point dropped it 0.2 ms after the join); a gap is
/// as long as the unit has asked in vain, so each one doubles the time. The first one is up to
/// [`APART_MS`] longer, by the interface's hardware address: devices that lost the network at the
/// same moment do not repeat in step (RFC 2131 §4.1), and one device always behaves the same.
const FIRST_GAP_NS: u64 = 1_000_000_000;
const LAST_GAP_NS: u64 = 10_000_000_000;
const APART_MS: u64 = 255;
const MS_NS: u64 = 1_000_000;

/// The first gap of the interface with this hardware address.
fn first_gap(address: &[u8]) -> u64 {
    // FNV-1a: neighbouring addresses of one maker come out far apart.
    let hash = address.iter().fold(0xCBF2_9CE4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01B3)
    });
    FIRST_GAP_NS + (hash >> 40) % (APART_MS + 1) * MS_NS
}

/// How the NIC gets its address (declared per MAC by the caller's profile table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddrProfile {
    /// The library's DHCPv4 client.
    Dhcp,
    /// A declared address, prefix and gateway.
    Static { addr: [u8; 4], prefix: u8, gateway: Option<[u8; 4]> },
}

/// The NIC's address as the stack uses it now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddrState {
    pub addr: [u8; 4],
    pub prefix: u8,
    pub gateway: Option<[u8; 4]>,
    /// Up to two name servers (zero = none).
    pub dns: [[u8; 4]; 2],
    /// Up to two time servers of the lease, option 42 (zero = none; RFC-0131).
    pub ntp: [[u8; 4]; 2],
    /// From DHCP (`false` = the static profile).
    pub leased: bool,
}

/// A lease as the server acknowledged it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub state: AddrState,
    /// The server's identifier (option 54).
    pub server: [u8; 4],
    /// Options 51, 58 and 59 in seconds (`None` = the server did not name it, or the packet
    /// in the library's buffer was not this acknowledgement).
    pub lease_s: Option<u32>,
    pub t1_s: Option<u32>,
    pub t2_s: Option<u32>,
    /// When the lease ends, on the clock the turns are given (ns): the acknowledging turn's
    /// clock plus the lease time the library uses. Times not known: that turn's clock.
    pub expires_ns: u64,
}

/// What the unit made of the address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddrChange {
    /// The declared profile was applied (at attach).
    Static(AddrState),
    /// The server acknowledged a lease (a first one, the held one again, or another): applied.
    Lease(Lease),
    /// The server refused the lease the unit possessed: removed.
    Nak(AddrState),
    /// The lease the unit possessed ran out: removed.
    Expired(AddrState),
}

/// How often the unit was started and stopped (the role's "exactly one" is counted here).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnitRuns {
    pub resumes: u32,
    pub parks: u32,
}

/// The address source and what it last applied.
#[derive(Default)]
pub struct Dhcp {
    /// The DHCP profile was started (`false`: none, or the static one).
    dynamic: bool,
    /// The library's socket while it runs (in the engine's set).
    handle: Option<SocketHandle>,
    /// The library's socket while the unit is parked (reset, outside every set).
    parked: Option<dhcpv4::Socket<'static>>,
    current: Option<AddrState>,
    /// The lease the unit possesses: the library holds its timers.
    lease: Option<Lease>,
    /// Since when the unit asks without a lease (`None`: it does not ask, or not yet).
    asking: Option<u64>,
    runs: UnitRuns,
}

/// `lo`'s first address.
pub const LOOPBACK: [u8; 4] = [127, 0, 0, 1];

/// The options the client asks for: subnet mask, router and name servers (the library's own
/// list) and the network's time servers (option 42, RFC-0131).
const PARAMETERS: &[u8] = &[1, 3, 6, lease::OPT_NTP];

/// The library's socket with a buffer for the packet it accepted last (the lease times are
/// read from it). The buffer lives as long as the socket's type demands — the process; the
/// socket is made once per engine and kept through every park.
fn new_socket() -> dhcpv4::Socket<'static> {
    let mut socket = dhcpv4::Socket::new();
    socket.set_parameter_request_list(PARAMETERS);
    socket.set_receive_packet_buffer(Box::leak(vec![0u8; PACKET_MAX].into_boxed_slice()));
    socket
}

/// Back to DISCOVER; the `Deconfigured` a reset raises for a lease the socket held is taken
/// here — giving the lease up is the caller's decision, not a change of the address.
fn restart(socket: &mut dhcpv4::Socket<'static>) {
    socket.reset();
    let _ = socket.poll();
}

impl Dhcp {
    /// The address now, if any.
    pub fn current(&self) -> Option<AddrState> {
        self.current
    }

    /// The lease the unit possesses (its expiry is the library's deadline); `None` while
    /// parked, while it asks the network again, and for the static profile.
    pub fn lease(&self) -> Option<Lease> {
        self.lease
    }

    /// Whether the library's socket is in the engine's set.
    pub fn running(&self) -> bool {
        self.handle.is_some()
    }

    pub fn runs(&self) -> UnitRuns {
        self.runs
    }

    /// Starts the profile on an attached NIC. A static profile applies at once and returns
    /// the change; the DHCP profile is started PARKED (a unit that runs is left running, an
    /// applied lease stays) — the caller resumes it when the link says so.
    pub(crate) fn start(
        &mut self,
        profile: AddrProfile,
        set: &mut Sockets,
        nic: &mut Interface,
    ) -> Option<AddrState> {
        match profile {
            AddrProfile::Dhcp => {
                // A declared address does not outlive its profile.
                if self.current.is_some_and(|s| !s.leased) {
                    self.current = None;
                    clear(nic);
                }
                self.dynamic = true;
                if self.handle.is_none() && self.parked.is_none() {
                    self.parked = Some(new_socket());
                }
                None
            }
            AddrProfile::Static { addr, prefix, gateway } => {
                if let Some(h) = self.handle.take() {
                    let _ = set.remove(h);
                }
                self.parked = None;
                self.dynamic = false;
                self.lease = None;
                let state =
                    AddrState { addr, prefix: prefix.min(32), gateway, ..AddrState::default() };
                apply(&state, nic);
                self.current = Some(state);
                Some(state)
            }
        }
    }

    /// Stops the unit: its socket leaves the set (no frame, no deadline), the lease it
    /// possessed is given up — the applied address stays, its expiry is the caller's from
    /// here. `false` = it was not running.
    pub(crate) fn park(&mut self, set: &mut Sockets) -> bool {
        let Some(handle) = self.handle.take() else { return false };
        if let Some(Socket::Dhcpv4(mut socket)) = set.remove(handle) {
            restart(&mut socket);
            self.parked = Some(socket);
        }
        self.lease = None;
        self.asking = None;
        self.runs.parks = self.runs.parks.wrapping_add(1);
        true
    }

    /// Asks the network (again): the socket enters the set at DISCOVER, or restarts there if
    /// it runs. A lease the unit possessed is given up (the address stays applied until a
    /// result or the caller's expiry). `false` = no DHCP profile.
    pub(crate) fn resume(&mut self, set: &mut Sockets) -> bool {
        if !self.dynamic {
            return false;
        }
        match self.handle {
            Some(handle) => {
                if let Some(socket) = set.get_mut::<dhcpv4::Socket>(handle) {
                    restart(socket);
                }
            }
            None => {
                let socket = self.parked.take().unwrap_or_else(new_socket);
                self.handle = Some(set.add(socket));
            }
        }
        self.lease = None;
        self.asking = None;
        self.runs.resumes = self.runs.resumes.wrapping_add(1);
        true
    }

    /// The caller's expiry of a held lease the unit does not possess: the address is removed.
    /// `None` (nothing done) while the unit possesses a lease — that expiry is the library's —
    /// and for an address that is not a lease.
    pub(crate) fn expire(&mut self, nic: &mut Interface) -> Option<AddrState> {
        if self.lease.is_some() {
            return None;
        }
        let old = self.current.filter(|s| s.leased)?;
        self.current = None;
        clear(nic);
        Some(old)
    }

    /// Before a poll at `now_ns`: how long the library waits after a DISCOVER it sends in it.
    pub(crate) fn before_poll(&mut self, set: &mut Sockets, nic: &Interface, now_ns: u64) {
        let Some(handle) = self.handle.filter(|_| self.lease.is_none()) else { return };
        let Some(socket) = set.get_mut::<dhcpv4::Socket>(handle) else { return };
        let since = *self.asking.get_or_insert(now_ns);
        let first = first_gap(nic.hardware_addr().as_bytes());
        let gap = now_ns.saturating_sub(since).clamp(first, LAST_GAP_NS);
        let mut retry = dhcpv4::RetryConfig::default();
        retry.discover_timeout = Duration::from_micros(gap / 1000);
        retry.initial_request_timeout = Duration::from_micros(first / 1000);
        socket.set_retry_config(retry);
    }

    /// After a poll at `now_ns`: what the library's DHCP socket decided, applied.
    pub(crate) fn after_poll(
        &mut self,
        set: &mut Sockets,
        nic: &mut Interface,
        now_ns: u64,
    ) -> Option<AddrChange> {
        let socket = set.get_mut::<dhcpv4::Socket>(self.handle?)?;
        match socket.poll()? {
            dhcpv4::Event::Configured(cfg) => {
                let mut dns = [[0u8; 4]; 2];
                for (slot, server) in dns.iter_mut().zip(cfg.dns_servers.iter()) {
                    *slot = server.octets();
                }
                let addr = cfg.address.address().octets();
                // The buffer holds the packet accepted LAST: it counts only if it is this
                // address's acknowledgement.
                let acked = cfg
                    .packet
                    .and_then(|p| lease::parse(p.into_inner()).ok())
                    .filter(|a| a.message_type == lease::ACK && a.your_ip == addr);
                // The time servers come from the acknowledgement; not read, the ones this
                // address had stay (a renewal whose packet was not kept names no new list).
                let ntp = acked.map(|a| a.ntp).unwrap_or_else(|| {
                    self.lease.filter(|l| l.state.addr == addr).map_or([[0; 4]; 2], |l| l.state.ntp)
                });
                let state = AddrState {
                    addr,
                    prefix: cfg.address.prefix_len(),
                    gateway: cfg.router.map(|r| r.octets()),
                    dns,
                    ntp,
                    leased: true,
                };
                // The library counts from the turn's clock in microseconds.
                let base = now_ns / 1000 * 1000;
                let expires_ns = match acked {
                    Some(a) => {
                        let secs = u64::from(a.lease_s.unwrap_or(lease::DEFAULT_LEASE_S));
                        base.saturating_add(secs.saturating_mul(1_000_000_000))
                    }
                    // Times not read: never later than what was known for this address.
                    None => self
                        .lease
                        .filter(|l| l.state.addr == state.addr)
                        .map_or(base, |l| l.expires_ns),
                };
                let lease = Lease {
                    state,
                    server: cfg.server.identifier.octets(),
                    lease_s: acked.and_then(|a| a.lease_s),
                    t1_s: acked.and_then(|a| a.t1_s),
                    t2_s: acked.and_then(|a| a.t2_s),
                    expires_ns,
                };
                // The same lease again (a renewal, a revalidation) changes no interface: the
                // neighbours and the routes stay as they are.
                if self.current != Some(state) {
                    apply(&state, nic);
                }
                self.current = Some(state);
                self.lease = Some(lease);
                self.asking = None;
                Some(AddrChange::Lease(lease))
            }
            dhcpv4::Event::Deconfigured => {
                // Only a lease the unit possesses ends here (a restart's event is taken there).
                let lease = self.lease.take()?;
                self.current = None;
                clear(nic);
                Some(if now_ns >= lease.expires_ns {
                    AddrChange::Expired(lease.state)
                } else {
                    AddrChange::Nak(lease.state)
                })
            }
        }
    }
}

fn apply(s: &AddrState, nic: &mut Interface) {
    let own = Ipv4Address::from(s.addr);
    nic.update_ip_addrs(|a| {
        a.clear();
        let _ = a.push(IpCidr::Ipv4(Ipv4Cidr::new(own, s.prefix)));
    });
    match s.gateway {
        Some(gw) => {
            let _ = nic.routes_mut().add_default_ipv4_route(Ipv4Address::from(gw));
        }
        None => {
            let _ = nic.routes_mut().remove_default_ipv4_route();
        }
    }
}

fn clear(nic: &mut Interface) {
    nic.update_ip_addrs(|a| a.clear());
    let _ = nic.routes_mut().remove_default_ipv4_route();
}

#[cfg(test)]
mod tests {
    use super::{first_gap, APART_MS, FIRST_GAP_NS, MS_NS};

    /// A floor full of devices from one maker, back after the same power cut.
    #[test]
    fn neighbours_do_not_ask_in_step() {
        let gaps = (0..64).map(|last| first_gap(&[2, 0, 0, 0, 0, last]));
        let mut gaps: Vec<u64> = gaps.collect();
        assert!(gaps.iter().all(|gap| (0..=APART_MS * MS_NS).contains(&(gap - FIRST_GAP_NS))));
        gaps.sort_unstable();
        gaps.dedup();
        assert!(gaps.len() >= 48, "{} different ones of 64", gaps.len());
    }
}
