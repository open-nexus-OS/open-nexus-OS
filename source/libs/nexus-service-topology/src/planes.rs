// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The device planes a machine may lack, the driver processes of each plane, and the
//! services that run only where the plane exists. Whether a device exists — and which driver
//! binds it — is a fact of the device tree, read once by init, never something a service finds
//! out by trying: init resumes a driver listed here only when the tree names a device it binds
//! (the rule is per driver, RFC-0105 §1 amendment 2026-12-14), resumes a plane's other services
//! only on a machine that has the plane, and grants the device's window before that resume. A
//! service therefore reads its device slot exactly once; there is no probe, no retry and no
//! deadline to write.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace
//! TEST_COVERAGE: host tests below + `nexus-init`'s resume-set and barrier tests

use crate::ServiceId;

/// A device plane the device tree may or may not carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DevicePlane {
    /// A network device.
    Net = 0,
    /// An I2C controller (RFC-0130): the devices behind it are named by tree path.
    I2c = 1,
    /// An SD host with an SDIO function behind it (ADR-0114), and every host in its register page.
    Sdio = 2,
}

impl DevicePlane {
    /// Every plane.
    pub const ALL: [DevicePlane; 3] = [DevicePlane::Net, DevicePlane::I2c, DevicePlane::Sdio];

    /// The name init's lines carry (`init: net plane none …`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Net => "net",
            Self::I2c => "i2c",
            Self::Sdio => "sdio",
        }
    }

    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The driver processes of each plane: the holders of a device's window and line, or the client of
/// the bus owner that holds them ([`PLANE_CLIENTS`]). Which of them runs is the tree's answer (init
/// binds the driver of the device the tree names). A driver of a plane is the only kind of service
/// the stack accepts a device ring from (RFC-0105 §1 `ATTACH`).
pub const PLANE_DRIVERS: &[(ServiceId, DevicePlane)] = &[
    (ServiceId::Virtionetd, DevicePlane::Net), // virtio-net (RFC-0105)
    (ServiceId::Emacd, DevicePlane::Net),      // the board's Ethernet MAC (TASK-0138)
    (ServiceId::I2cd, DevicePlane::I2c),       // the SoC's I2C controller (RFC-0130)
    (ServiceId::Sdhostd, DevicePlane::Sdio),   // the SDIO host's page (ADR-0114)
    (ServiceId::Wifid, DevicePlane::Net),      // the WiFi chip behind it (ADR-0115)
    (ServiceId::Wlansimd, DevicePlane::Net),   // the simulated radio of a proof machine
];
const _: () = assert!(PLANE_DRIVERS.len() <= 8, "the bound-driver set is one byte");

/// What a network driver's device is connected by (RFC-0137). It decides the interface the device
/// becomes, which one leads when both have a network, and whether strangers may connect in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetMedium {
    /// A wire someone plugged in.
    Cable,
    /// A network joined over the air.
    Radio,
}

/// The medium of `driver`'s device. `None` for a service that drives no network device: a driver
/// without a row here gets no interface.
#[must_use]
pub const fn net_medium(driver: ServiceId) -> Option<NetMedium> {
    match driver {
        ServiceId::Virtionetd | ServiceId::Emacd => Some(NetMedium::Cable),
        ServiceId::Wifid | ServiceId::Wlansimd => Some(NetMedium::Radio),
        _ => None,
    }
}

/// The network drivers whose device is connected by `medium`, in table order: the readers a WiFi
/// network's key names (RFC-0136) are the radio's.
pub fn net_drivers(medium: NetMedium) -> impl Iterator<Item = ServiceId> {
    drivers_of(DevicePlane::Net).filter(move |svc| net_medium(*svc) == Some(medium))
}

/// The drivers whose device is behind another plane's bus: they hold no window and reach it through
/// that plane's driver, which serves nobody else (RFC-0135 "Control": the kernel's sender id is a
/// service of this list). init binds such a driver with the bus it stands on.
pub const PLANE_CLIENTS: &[(ServiceId, DevicePlane)] = &[(ServiceId::Wifid, DevicePlane::Sdio)];

/// The services that run only on a machine with the plane, besides its drivers: the services
/// whose whole job stands on it. A client that merely may call the stack (the proof harness) is
/// not listed — it runs everywhere and skips what the machine lacks.
pub const PLANE_NEEDS: &[(ServiceId, DevicePlane)] = &[
    (ServiceId::Netstackd, DevicePlane::Net), // the stack a driver attaches its ring to
    (ServiceId::Ingressd, DevicePlane::Net),  // exposes listeners on the network
    (ServiceId::Dsoftbusd, DevicePlane::Net), // the distributed bus over the network
];

/// The planes a machine has and the drivers bound to their devices. Built by init from the
/// device tree and by nobody else: a set a service could assemble would be a claim, this one is
/// a reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[must_use]
pub struct Planes {
    planes: u8,
    /// Bit `i` = `PLANE_DRIVERS[i]` binds a device the tree names.
    drivers: u8,
}

impl Planes {
    /// A machine with none of the optional planes.
    pub const NONE: Planes = Planes { planes: 0, drivers: 0 };

    /// This set plus `driver` bound to a device the tree names, and so its plane. A service that
    /// is not a plane driver changes nothing.
    pub fn with_driver(self, driver: ServiceId) -> Planes {
        match PLANE_DRIVERS.iter().position(|(svc, _)| *svc == driver) {
            Some(i) => Planes {
                planes: self.planes | PLANE_DRIVERS[i].1.bit(),
                drivers: self.drivers | 1 << i,
            },
            None => self,
        }
    }

    /// `true` if the machine has `plane`.
    #[must_use]
    pub const fn has(self, plane: DevicePlane) -> bool {
        self.planes & plane.bit() != 0
    }

    /// `true` if `driver` is bound to a device the tree names.
    #[must_use]
    pub fn binds(self, driver: ServiceId) -> bool {
        PLANE_DRIVERS
            .iter()
            .position(|(svc, _)| *svc == driver)
            .is_some_and(|i| self.drivers & 1 << i != 0)
    }

    /// The plane `service` needs and this machine does not give it, if any: for a driver, its
    /// plane unless it is bound; for a plane's other services, the plane unless it exists.
    #[must_use]
    pub fn missing_for(self, service: ServiceId) -> Option<DevicePlane> {
        if let Some(plane) = driver_plane(service) {
            return (!self.binds(service)).then_some(plane);
        }
        needs_plane(service).filter(|plane| !self.has(*plane))
    }
}

/// The plane `service` drives, if it is a plane driver.
#[must_use]
pub fn driver_plane(service: ServiceId) -> Option<DevicePlane> {
    PLANE_DRIVERS.iter().find(|(svc, _)| *svc == service).map(|(_, plane)| *plane)
}

/// The plane `service` needs, if it needs one: its own plane for a driver, else its listed one.
#[must_use]
pub fn needs_plane(service: ServiceId) -> Option<DevicePlane> {
    driver_plane(service)
        .or_else(|| PLANE_NEEDS.iter().find(|(svc, _)| *svc == service).map(|(_, plane)| *plane))
}

/// The plane whose bus `service`'s device is behind, if it holds no window of its own.
#[must_use]
pub fn client_of(service: ServiceId) -> Option<DevicePlane> {
    PLANE_CLIENTS.iter().find(|(svc, _)| *svc == service).map(|(_, plane)| *plane)
}

/// The drivers of `plane`, in table order.
pub fn drivers_of(plane: DevicePlane) -> impl Iterator<Item = ServiceId> {
    PLANE_DRIVERS.iter().filter(move |(_, p)| *p == plane).map(|(svc, _)| *svc)
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use super::*;

    fn every_driver() -> Planes {
        PLANE_DRIVERS.iter().fold(Planes::NONE, |set, (svc, _)| set.with_driver(*svc))
    }

    #[test]
    fn a_service_is_listed_at_most_once() {
        let all: alloc::vec::Vec<ServiceId> =
            PLANE_DRIVERS.iter().chain(PLANE_NEEDS).map(|(svc, _)| *svc).collect();
        for (i, svc) in all.iter().enumerate() {
            assert!(!all[i + 1..].contains(svc), "{} is listed twice", svc.name());
        }
    }

    #[test]
    fn a_machine_without_the_plane_lacks_it_for_exactly_the_listed_services() {
        for svc in ServiceId::ALL {
            assert_eq!(Planes::NONE.missing_for(svc), needs_plane(svc), "{}", svc.name());
        }
    }

    #[test]
    fn a_machine_with_every_driver_bound_lacks_nothing() {
        let all = every_driver();
        for svc in ServiceId::ALL {
            assert_eq!(all.missing_for(svc), None, "{}", svc.name());
        }
        for plane in DevicePlane::ALL {
            assert!(all.has(plane) && !Planes::NONE.has(plane));
        }
    }

    /// The rule is per driver: a plane driver the tree does not bind is never resumed, even on a
    /// machine that has the plane through another driver.
    #[test]
    fn test_reject_resuming_a_driver_the_tree_does_not_bind() {
        for (i, (bound, plane)) in PLANE_DRIVERS.iter().enumerate() {
            let set = Planes::NONE.with_driver(*bound);
            assert!(set.has(*plane) && set.binds(*bound));
            for (j, (other, _)) in PLANE_DRIVERS.iter().enumerate() {
                if i != j {
                    assert_eq!(set.missing_for(*other), driver_plane(*other));
                }
            }
            for (svc, p) in PLANE_NEEDS {
                assert_eq!(set.missing_for(*svc), (p != plane).then_some(*p));
            }
        }
    }

    /// Exactly the network drivers have a medium: without one the stack gives no interface.
    #[test]
    fn every_network_driver_says_what_its_device_is_connected_by() {
        for svc in ServiceId::ALL {
            let drives = driver_plane(svc) == Some(DevicePlane::Net);
            assert_eq!(net_medium(svc).is_some(), drives, "{}", svc.name());
        }
        assert_eq!(net_medium(ServiceId::Wifid), Some(NetMedium::Radio));
    }

    #[test]
    fn a_service_that_is_no_driver_binds_nothing() {
        assert_eq!(Planes::NONE.with_driver(ServiceId::Netstackd), Planes::NONE);
    }

    /// A listed non-driver is connected to the plane by a declared route, either way: it calls a
    /// listed service (ingressd and dsoftbusd call the stack) or a plane driver calls it (the
    /// driver attaches its ring to the stack). A listed service with neither would be withheld
    /// for a plane it never uses.
    #[test]
    fn test_reject_a_plane_need_without_a_route_into_the_plane() {
        for (svc, plane) in PLANE_NEEDS {
            let reaches = crate::REQUIRED_ROUTES.iter().any(|(from, to)| {
                from == svc
                    && (PLANE_NEEDS.iter().any(|(s, p)| s == to && p == plane)
                        || driver_plane(*to) == Some(*plane))
            });
            let reached = crate::REQUIRED_ROUTES
                .iter()
                .any(|(from, to)| driver_plane(*from) == Some(*plane) && to == svc);
            assert!(
                reaches || reached,
                "{} needs {} but no route connects it to the plane",
                svc.name(),
                plane.name()
            );
        }
    }

    /// A client of a bus drives a device of ANOTHER plane, has a declared route to the bus owner,
    /// and is told by it, over a declared route back, that what it holds is void (RFC-0135).
    #[test]
    fn test_reject_a_bus_client_without_a_route_to_its_owner_and_back() {
        use crate::NamedSlot;
        let routed = |from, to| crate::REQUIRED_ROUTES.contains(&(from, to));
        let holds = |svc, name| crate::extra_slot(svc, name).is_some();
        for (client, bus) in PLANE_CLIENTS {
            let driven = driver_plane(*client).expect("a bus client is a driver");
            assert!(driven != *bus, "{} is a client of its own plane", client.name());
            assert_eq!(client_of(*client), Some(*bus));
            // Each end holds both halves of its own doorbell and moves SEND over; the client has no
            // line of a device.
            assert!(holds(*client, NamedSlot::SdioBusNotifyRecv));
            assert!(holds(*client, NamedSlot::SdioBusNotifySend));
            assert!(!holds(*client, NamedSlot::IrqNotify));
            for owner in drivers_of(*bus) {
                assert!(routed(*client, owner) && routed(owner, *client));
                assert_eq!(client_of(owner), None, "{} is a bus owner", owner.name());
                assert!(holds(owner, NamedSlot::SdioRequestNotifyRecv));
                assert!(holds(owner, NamedSlot::SdioRequestNotifySend));
            }
        }
    }

    /// RFC-0105 §1: a plane's drivers hold its device; the stack holds no device capability, so
    /// it must never be one of them, and every plane has at least one driver.
    #[test]
    fn test_reject_the_stack_as_a_net_driver() {
        assert!(drivers_of(DevicePlane::Net).all(|svc| svc != ServiceId::Netstackd));
        assert!(drivers_of(DevicePlane::Net).any(|svc| svc == ServiceId::Virtionetd));
        for plane in DevicePlane::ALL {
            assert!(drivers_of(plane).next().is_some(), "{} has no driver", plane.name());
        }
    }
}
