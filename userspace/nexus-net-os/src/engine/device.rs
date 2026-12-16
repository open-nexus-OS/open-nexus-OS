// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the engine's NIC side as its caller steers it (RFC-0105 §1 "Control", §2 "the
//! interface and its configuration"): attaching and dropping the device, the address and what
//! it routes, and the address unit's switch — `dhcp_resume` / `dhcp_park` and the expiry of a
//! held lease — which the configuration role (netstackd) alone operates. The engine itself
//! never reads the link word to decide anything.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through/stack.rs`, `tests/through/link.rs`

use nexus_driverkit::netring::STATE_ATTACHED;
use nexus_driverkit::shared_ring::RingError;
use smoltcp::iface::{Config, Interface};
use smoltcp::wire::{EthernetAddress, HardwareAddress};

use super::{instant, ip, Engine, Nic, Which};
use crate::dhcp::{AddrChange, AddrProfile, AddrState, Lease, UnitRuns};
use crate::phy_ring::PhyRing;
use crate::store::DeviceObject;

impl Engine {
    /// `ATTACH`: the device object (header checked, in-place layout checked), the address
    /// profile. A second attach replaces the device: lent buffers are forgotten, sockets and
    /// the lease live on. The DHCP profile starts PARKED: [`Self::dhcp_resume`] when the link
    /// is up. Publishes `STATE_ATTACHED` — notify the driver afterwards.
    pub fn attach(
        &mut self,
        dev: DeviceObject,
        profile: AddrProfile,
        now_ns: u64,
    ) -> Result<(), RingError> {
        let mut phy = PhyRing::attach(dev)?;
        let hw = HardwareAddress::Ethernet(EthernetAddress(phy.mac()));
        let iface = match self.nic.take() {
            Some(old) => {
                let mut iface = old.iface;
                iface.set_hardware_addr(hw);
                iface
            }
            None => {
                let mut cfg = Config::new(hw);
                cfg.random_seed = self.seed;
                let mut iface = Interface::new(cfg, &mut phy, instant(now_ns));
                // Groups joined before the first device: the table fits the library's.
                for (group, _) in self.udp.groups() {
                    let _ = iface.join_multicast_group(ip(group));
                }
                iface
            }
        };
        phy.set_state(STATE_ATTACHED);
        phy.service();
        let mut nic = Nic { iface, phy: Some(phy) };
        let applied =
            self.dhcp.start(profile, &mut self.sets[0], &mut nic.iface, &mut self.lo_iface);
        self.pending_addr = applied.map(AddrChange::Static);
        self.nic = Some(nic);
        self.next_ns = Some(now_ns);
        Ok(())
    }

    /// The attached device (link, counters, faults); `None` before `ATTACH` or after a fault.
    pub fn device(&self) -> Option<&PhyRing> {
        self.nic.as_ref()?.phy.as_ref()
    }

    /// Closes a device that broke its ring (`device().broken()`) or whose driver is gone; the
    /// interface, its address and every socket stay.
    pub fn drop_device(&mut self) {
        if let Some(nic) = &mut self.nic {
            nic.phy = None;
        }
    }

    /// The NIC's address now.
    pub fn addr(&self) -> Option<AddrState> {
        self.dhcp.current()
    }

    /// The lease the DHCP unit possesses (the library holds its timers); `None` while parked
    /// or asking again.
    pub fn lease(&self) -> Option<Lease> {
        self.dhcp.lease()
    }

    /// The link is up, on a new generation, or a device was attached: the DHCP unit asks the
    /// network (its first DISCOVER leaves with the next turn). `false` = no DHCP profile.
    pub fn dhcp_resume(&mut self, now_ns: u64) -> bool {
        let resumed = self.dhcp.resume(&mut self.sets[0]);
        if resumed {
            self.next_ns = Some(now_ns);
        }
        resumed
    }

    /// The link is down or the driver is gone: the DHCP unit leaves the socket set (no frame,
    /// no deadline). The address stays; a held lease's expiry is the caller's from here
    /// ([`Self::addr_expire`]). `false` = it was not running.
    pub fn dhcp_park(&mut self) -> bool {
        self.dhcp.park(&mut self.sets[0])
    }

    /// Whether the DHCP unit's socket is in the set.
    pub fn dhcp_running(&self) -> bool {
        self.dhcp.running()
    }

    /// How often the DHCP unit was resumed and parked.
    pub fn dhcp_runs(&self) -> UnitRuns {
        self.dhcp.runs()
    }

    /// The caller's expiry of a held lease: the address leaves both interfaces and the name
    /// servers go with it. `None` = nothing removed (no lease held, or the unit possesses it
    /// — then the expiry is the library's).
    pub fn addr_expire(&mut self) -> Option<AddrState> {
        let nic = self.nic.as_mut()?;
        let old = self.dhcp.expire(&mut nic.iface, &mut self.lo_iface)?;
        self.resolver.set_servers(&mut self.sets[0], [[0; 4]; 2]);
        Some(old)
    }

    /// The interface a remote address is reached over.
    pub fn target(&self, addr: [u8; 4]) -> Which {
        let own = self.dhcp.current().map(|s| s.addr);
        if addr[0] == 127 || own == Some(addr) {
            Which::Lo
        } else {
            Which::Nic
        }
    }

    /// The interfaces a listener (TCP backlog place, UDP bind) on `local` lives in.
    pub fn listen_ifaces(&self, local: [u8; 4]) -> &'static [Which] {
        let own = self.dhcp.current().map(|s| s.addr);
        match local {
            [127, ..] => &[Which::Lo],
            [0, 0, 0, 0] => &[Which::Nic, Which::Lo],
            a if own == Some(a) => &[Which::Nic, Which::Lo],
            _ => &[Which::Nic],
        }
    }
}
