// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the engine's NICs as their caller steers them (RFC-0105 §1 "Control", §2 "the
//! interface and its configuration", RFC-0137), each named by its [`NicId`]: attaching and
//! dropping the device, its address, and the address unit's switch — `dhcp_resume` /
//! `dhcp_park` and the expiry of a held lease — which the configuration role (netstackd) alone
//! operates. The engine itself never reads the link word to decide anything.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through/stack.rs`, `tests/through/link.rs`,
//!   `tests/through/two_nics.rs`

use nexus_driverkit::shared_ring::RingError;
use smoltcp::iface::{Config, Interface};
use smoltcp::wire::{EthernetAddress, HardwareAddress};

use super::{instant, ip, Engine, Nic, NicId};
use crate::dhcp::{AddrChange, AddrProfile, AddrState, Lease, UnitRuns};
use crate::phy_ring::PhyRing;
use crate::store::DeviceObject;

impl Engine {
    /// `ATTACH` of `nic`: the device object (header checked, in-place layout checked), the address
    /// profile. A second attach replaces the device: lent buffers are forgotten, sockets and
    /// the lease live on. The DHCP profile starts PARKED: [`Self::dhcp_resume`] when the link
    /// is up. Publishes `STATE_ATTACHED`, switched off until the caller says otherwise
    /// (`PhyRing::set_closed`) — notify the driver afterwards.
    pub fn attach(
        &mut self,
        nic: NicId,
        dev: DeviceObject,
        profile: AddrProfile,
        now_ns: u64,
    ) -> Result<(), RingError> {
        let mut phy = PhyRing::attach(dev)?;
        let hw = HardwareAddress::Ethernet(EthernetAddress(phy.mac()));
        let port = &mut self.ports[nic.idx()];
        let iface = match port.nic.take() {
            Some(old) => {
                let mut iface = old.iface;
                iface.set_hardware_addr(hw);
                iface
            }
            None => {
                let mut cfg = Config::new(hw);
                cfg.random_seed = self.seed ^ u64::from(nic.index()).rotate_right(8);
                let mut iface = Interface::new(cfg, &mut phy, instant(now_ns));
                // Groups joined before the first device: the table fits the library's.
                if self.inbound[nic.idx()] {
                    for (group, _) in self.udp.groups() {
                        let _ = iface.join_multicast_group(ip(group));
                    }
                }
                iface
            }
        };
        phy.say_state();
        phy.service();
        let mut attached = Nic { iface, phy: Some(phy) };
        let applied = port.dhcp.start(profile, &mut self.sets[nic.idx()], &mut attached.iface);
        port.pending_addr = applied.map(AddrChange::Static);
        port.nic = Some(attached);
        self.sync_lo();
        self.next_ns = Some(now_ns);
        Ok(())
    }

    /// `nic`'s device (link, counters, faults); `None` before `ATTACH` or after a fault.
    pub fn device(&self, nic: NicId) -> Option<&PhyRing> {
        self.ports[nic.idx()].nic.as_ref()?.phy.as_ref()
    }

    /// Closes a device that broke its ring (`device().broken()`) or whose driver is gone; the
    /// interface, its address and every socket stay.
    pub fn drop_device(&mut self, nic: NicId) {
        if let Some(nic) = &mut self.ports[nic.idx()].nic {
            nic.phy = None;
        }
    }

    /// The device has another hardware address since its link came up (a station's address is
    /// per network): the interface takes it before a frame leaves. `true` = it changed.
    pub fn follow_mac(&mut self, nic: NicId) -> bool {
        let Some(Nic { iface, phy: Some(phy) }) = &mut self.ports[nic.idx()].nic else {
            return false;
        };
        let hw = HardwareAddress::Ethernet(EthernetAddress(phy.reread_mac()));
        let changed = iface.hardware_addr() != hw;
        if changed {
            iface.set_hardware_addr(hw);
        }
        changed
    }

    /// `nic`'s address now.
    pub fn addr(&self, nic: NicId) -> Option<AddrState> {
        self.ports[nic.idx()].dhcp.current()
    }

    /// The lease `nic`'s DHCP unit possesses (the library holds its timers); `None` while
    /// parked or asking again.
    pub fn lease(&self, nic: NicId) -> Option<Lease> {
        self.ports[nic.idx()].dhcp.lease()
    }

    /// The link is up, on a new generation, or a device was attached: the DHCP unit asks the
    /// network (its first DISCOVER leaves with the next turn). `false` = no DHCP profile.
    pub fn dhcp_resume(&mut self, nic: NicId, now_ns: u64) -> bool {
        let resumed = self.ports[nic.idx()].dhcp.resume(&mut self.sets[nic.idx()]);
        if resumed {
            self.next_ns = Some(now_ns);
        }
        resumed
    }

    /// The link is down or the driver is gone: the DHCP unit leaves the socket set (no frame,
    /// no deadline). The address stays; a held lease's expiry is the caller's from here
    /// ([`Self::addr_expire`]). `false` = it was not running.
    pub fn dhcp_park(&mut self, nic: NicId) -> bool {
        self.ports[nic.idx()].dhcp.park(&mut self.sets[nic.idx()])
    }

    /// Whether the DHCP unit's socket is in the set.
    pub fn dhcp_running(&self, nic: NicId) -> bool {
        self.ports[nic.idx()].dhcp.running()
    }

    /// How often the DHCP unit was resumed and parked.
    pub fn dhcp_runs(&self, nic: NicId) -> UnitRuns {
        self.ports[nic.idx()].dhcp.runs()
    }

    /// The caller's expiry of a held lease: the address leaves the NIC and `lo`, and the name
    /// servers go with it. `None` = nothing removed (no lease held, or the unit possesses it
    /// — then the expiry is the library's).
    pub fn addr_expire(&mut self, nic: NicId) -> Option<AddrState> {
        let port = &mut self.ports[nic.idx()];
        let old = port.dhcp.expire(&mut port.nic.as_mut()?.iface)?;
        port.resolver.set_servers(&mut self.sets[nic.idx()], [[0; 4]; 2]);
        self.sync_lo();
        Some(old)
    }
}
