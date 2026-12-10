// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the NIC's address (RFC-0105 §2 "Timers"): the library's DHCPv4 state machine, or a
//! declared static profile when the caller says so — never a fallback by deadline. What a poll
//! made of the address (`Configured` / `Deconfigured`) is applied to both interfaces at once:
//! the NIC gets the address and the default route, `lo` gets the same address as its second one
//! (the hairpin: a stream to the own address runs over `lo`).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (a scripted DHCP server; the static profile)
//!
//! INVARIANTS: the library's DHCP socket is the only one that changes the NIC's address; a
//! lease the library refuses never reaches the interfaces; every change raises one event.

use smoltcp::iface::{Interface, SocketHandle};
use smoltcp::socket::dhcpv4;
use smoltcp::wire::{IpAddress, IpCidr, Ipv4Address, Ipv4Cidr};

use crate::tcp::Sockets;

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
    /// From DHCP (`false` = the static profile).
    pub leased: bool,
}

/// The address source and what it last applied.
#[derive(Default)]
pub struct Dhcp {
    handle: Option<SocketHandle>,
    current: Option<AddrState>,
}

/// `lo`'s first address.
pub const LOOPBACK: [u8; 4] = [127, 0, 0, 1];

impl Dhcp {
    /// The address now, if any.
    pub fn current(&self) -> Option<AddrState> {
        self.current
    }

    /// Starts the profile on a freshly attached NIC. A static profile applies at once and
    /// returns the change; DHCP adds the library's socket to the NIC's set (once).
    pub(crate) fn start(
        &mut self,
        profile: AddrProfile,
        set: &mut Sockets,
        nic: &mut Interface,
        lo: &mut Interface,
    ) -> Option<AddrState> {
        match profile {
            AddrProfile::Dhcp => {
                if self.handle.is_none() {
                    self.handle = Some(set.add(dhcpv4::Socket::new()));
                }
                // A replaced device keeps its lease (the socket lives on); re-apply it.
                self.current.inspect(|s| apply(s, nic, lo))
            }
            AddrProfile::Static { addr, prefix, gateway } => {
                if let Some(h) = self.handle.take() {
                    let _ = set.remove(h);
                }
                let state =
                    AddrState { addr, prefix: prefix.min(32), gateway, ..AddrState::default() };
                apply(&state, nic, lo);
                self.current = Some(state);
                Some(state)
            }
        }
    }

    /// After a poll: what the library's DHCP socket decided, applied; `Some` = it changed
    /// (`up` = configured).
    pub(crate) fn after_poll(
        &mut self,
        set: &mut Sockets,
        nic: &mut Interface,
        lo: &mut Interface,
    ) -> Option<(AddrState, bool)> {
        let socket = set.get_mut::<dhcpv4::Socket>(self.handle?)?;
        match socket.poll()? {
            dhcpv4::Event::Configured(cfg) => {
                let mut dns = [[0u8; 4]; 2];
                for (slot, server) in dns.iter_mut().zip(cfg.dns_servers.iter()) {
                    *slot = server.octets();
                }
                let state = AddrState {
                    addr: cfg.address.address().octets(),
                    prefix: cfg.address.prefix_len(),
                    gateway: cfg.router.map(|r| r.octets()),
                    dns,
                    leased: true,
                };
                apply(&state, nic, lo);
                self.current = Some(state);
                Some((state, true))
            }
            dhcpv4::Event::Deconfigured => {
                let old = self.current.take()?;
                clear(nic, lo);
                Some((old, false))
            }
        }
    }
}

fn apply(s: &AddrState, nic: &mut Interface, lo: &mut Interface) {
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
    lo.update_ip_addrs(|a| {
        a.clear();
        let _ = a.push(IpCidr::new(IpAddress::Ipv4(Ipv4Address::from(LOOPBACK)), 8));
        let _ = a.push(IpCidr::new(IpAddress::Ipv4(own), 32));
    });
}

fn clear(nic: &mut Interface, lo: &mut Interface) {
    nic.update_ip_addrs(|a| a.clear());
    let _ = nic.routes_mut().remove_default_ipv4_route();
    lo.update_ip_addrs(|a| {
        a.clear();
        let _ = a.push(IpCidr::new(IpAddress::Ipv4(Ipv4Address::from(LOOPBACK)), 8));
    });
}
