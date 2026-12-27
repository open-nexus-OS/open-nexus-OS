// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What a server's respawn re-pins in its clients (RFC-0112, amendment 2026-11-02) —
//! every declared leg of every service that routes TO the server, read from `SERVICE_SPECS`, so
//! a new client of a respawnable server is re-pinned by declaring it, never by a list kept
//! beside the declarations. A leg's SEND half named the dead server's request endpoint; a
//! `SharedResponse` leg's RECV half its response endpoint (both die with their owner); a
//! `ReplyInbox`/`PrivateInbox` leg's replies ride the client's own inbox, which survives. And
//! the handles a respawned server's own legs are pinned from (`LegHandles`): what init keeps of
//! bootstrap for it, and how a kept handle follows a target that itself came back (`PlaneLegs`).
//! Which services come back, and what a plane driver holds of the machine's devices — a window,
//! or by its place none — at boot and at its respawn by the same rule (RFC-0134, ADR-0114). Pure
//! and host-tested; applied by `bootstrap::{windowd_respawn, plane_respawn, respawn_legs}` and
//! `bootstrap::device_planes`.
//! OWNERS: @runtime @reliability
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (windowd's five client legs; every one of its own legs
//!   answered; the net and SDIO planes' drivers respawnable, each with its own window alone, a bus
//!   client with none; a kept handle following its target's respawn)

use crate::service_topology::{
    client_of, driver_plane, drivers_of, DevicePlane, RouteKind, ServiceId, SlotPair,
    PLANE_DRIVERS, SERVICE_SPECS,
};

/// The services init brings back after a failure: the pilot (ADR-0057), the compositor
/// (RFC-0112) and the plane drivers of [`plane_driver`]. The other device drivers have no
/// contract for their clients when they come back.
#[must_use]
pub fn respawnable(id: ServiceId) -> bool {
    matches!(id, ServiceId::Pinched | ServiceId::Windowd) || plane_driver(id)
}

/// A driver the plane arm brings back: every driver of the net plane (RFC-0105 §1: the stack
/// takes its device ring again; RFC-0134: it claims its device before it names memory to it) and
/// of the SDIO plane (RFC-0135: the host's owner resets every host of its page and claims it; its
/// client is told that what it holds is void).
#[must_use]
pub fn plane_driver(id: ServiceId) -> bool {
    matches!(driver_plane(id), Some(DevicePlane::Net | DevicePlane::Sdio))
}

/// The windows the tree gives the drivers of [`plane_driver`], read once at boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaneWindows<W> {
    /// The virtio-net transport: virtionetd's.
    pub virtio_net: Option<W>,
    /// The board's Ethernet MAC: emacd's.
    pub board_mac: Option<W>,
    /// The SDIO host's page, every host in it (`page_group`): sdhostd's.
    pub sdio: Option<W>,
    /// The machine runs the simulated radio, which has no window: wlansimd's.
    pub simulated_radio: bool,
}

/// The loader's profile (`/chosen/nexus,boot-profile`) of the proof machine with the simulated
/// radio. No board's loader writes a profile.
pub const SIMULATED_RADIO_PROFILE: &str = "wlan-sim";

impl<W: Copy> PlaneWindows<W> {
    /// The window `owner` is granted, and the class policyd is asked for.
    fn of(&self, owner: ServiceId) -> Option<(W, &'static str)> {
        match owner {
            ServiceId::Virtionetd => self.virtio_net.map(|w| (w, "device.mmio.net")),
            ServiceId::Emacd => self.board_mac.map(|w| (w, "device.mmio.net")),
            ServiceId::Sdhostd => self.sdio.map(|w| (w, "device.mmio.sdio")),
            _ => None,
        }
    }
}

/// What a plane driver holds of the machine's devices. Boot and respawn both grant what
/// [`plane_holds`] answers, so a driver that came back holds what it held and nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds<W> {
    /// Its device's window, asked of policyd under `class`.
    Window {
        /// The window the tree gives it.
        window: W,
        /// The RFC-0017 class of the grant.
        class: &'static str,
    },
    /// No window, by its place: its device is behind a bus another driver owns
    /// (`PLANE_CLIENTS`), and that bus is on this machine; or its device is modelled in its own
    /// process. It runs, and is never granted one.
    Windowless,
    /// Nothing: the tree names no device of it and no bus for it, or it is no plane driver.
    Nothing,
}

/// What `driver` holds, given the windows the tree names. A client of another driver's bus is
/// asked first: it holds no window whatever the tree names.
#[must_use]
pub fn plane_holds<W: Copy>(driver: ServiceId, windows: &PlaneWindows<W>) -> Holds<W> {
    if let Some(bus) = client_of(driver) {
        let on_this_machine = drivers_of(bus).any(|owner| windows.of(owner).is_some());
        return if on_this_machine { Holds::Windowless } else { Holds::Nothing };
    }
    if driver == ServiceId::Wlansimd && windows.simulated_radio {
        return Holds::Windowless;
    }
    match windows.of(driver) {
        Some((window, class)) => Holds::Window { window, class },
        None => Holds::Nothing,
    }
}

/// One client leg into a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientLeg {
    /// The service that routes to the server.
    pub client: ServiceId,
    /// How the server's replies reach it.
    pub kind: RouteKind,
    /// Its declared slots of the leg.
    pub slots: SlotPair,
}

impl ClientLeg {
    /// Whether the leg's RECV half names the server's response endpoint (`SharedResponse`): it
    /// died with the server and is re-pinned with the SEND half.
    #[must_use]
    pub fn takes_response(&self) -> bool {
        matches!(self.kind, RouteKind::SharedResponse)
    }
}

/// Every declared leg into `server`, in `SERVICE_SPECS` order.
pub fn client_legs_of(server: ServiceId) -> impl Iterator<Item = ClientLeg> {
    SERVICE_SPECS.iter().flat_map(move |spec| {
        spec.routes_to.iter().filter(move |route| route.to == server).map(move |route| ClientLeg {
            client: spec.id,
            kind: route.kind,
            slots: route.slots,
        })
    })
}

/// The endpoints a respawned server's own legs are pinned from, kept from bootstrap: a server
/// pair (request, response) per `SharedResponse` target, a request endpoint per `ReplyInbox`
/// target. Init's slot numbers; `None` where the image does not carry the target.
#[derive(Clone, Copy, Debug, Default)]
pub struct LegHandles {
    pairs: [(Option<ServiceId>, (u32, u32)); MAX_KEPT],
    requests: [(Option<ServiceId>, u32); MAX_KEPT],
}

/// Targets one respawnable server's legs name (windowd: seven, a net driver: three at most).
const MAX_KEPT: usize = 8;

impl LegHandles {
    /// Keeps `target`'s server pair.
    pub fn keep_pair(&mut self, target: ServiceId, pair: Option<(u32, u32)>) {
        if let (Some(pair), Some(free)) = (pair, self.pairs.iter_mut().find(|p| p.0.is_none())) {
            *free = (Some(target), pair);
        }
    }

    /// Keeps `target`'s request endpoint.
    pub fn keep_request(&mut self, target: ServiceId, req: Option<u32>) {
        if let (Some(req), Some(free)) = (req, self.requests.iter_mut().find(|r| r.0.is_none())) {
            *free = (Some(target), req);
        }
    }

    /// `target`'s server pair, if kept.
    #[must_use]
    pub fn pair(&self, target: ServiceId) -> Option<(u32, u32)> {
        self.pairs.iter().find(|p| p.0 == Some(target)).map(|p| p.1)
    }

    /// The request endpoint a leg to `target` sends on: a kept request endpoint, or the
    /// request half of a kept pair.
    #[must_use]
    pub fn request(&self, target: ServiceId) -> Option<u32> {
        self.requests
            .iter()
            .find(|r| r.0 == Some(target))
            .map(|r| r.1)
            .or_else(|| self.pair(target).map(|(req, _)| req))
    }

    /// Whether every leg `server`'s declaration names has its endpoint here.
    #[must_use]
    pub fn answers_every_leg_of(&self, server: ServiceId) -> bool {
        let Some(spec) = SERVICE_SPECS.iter().find(|s| s.id == server) else { return false };
        spec.routes_to.iter().all(|route| match route.kind {
            RouteKind::SharedResponse => self.pair(route.to).is_some(),
            RouteKind::ReplyInbox | RouteKind::PrivateInbox { .. } => {
                self.request(route.to).is_some()
            }
        })
    }

    /// `target` came back behind a new server pair: every handle kept of it names the new
    /// endpoints from here on (the old ones died with the instance before). `true` if one did.
    pub fn follow(&mut self, target: ServiceId, pair: (u32, u32)) -> bool {
        let mut followed = false;
        for kept in self.pairs.iter_mut().filter(|kept| kept.0 == Some(target)) {
            kept.1 = pair;
            followed = true;
        }
        for kept in self.requests.iter_mut().filter(|kept| kept.0 == Some(target)) {
            kept.1 = pair.0;
            followed = true;
        }
        followed
    }
}

/// The kept handles of every plane driver that comes back, and the server pairs init holds of
/// the ones that did. Two such drivers may hold legs to each other (the SD host's owner and the
/// driver of the function behind it): a handle kept at bootstrap names the peer's FIRST
/// instance, so it has to follow every respawn of the peer, or the next respawn of its holder
/// pins a dead endpoint.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaneLegs {
    legs: [(Option<ServiceId>, LegHandles); PLANE_DRIVERS_MAX],
    /// The pair a driver's last respawn minted, open in init because a kept leg names it.
    held: [(Option<ServiceId>, (u32, u32)); PLANE_DRIVERS_MAX],
}

/// The topology's own bound (`Planes` keeps the bound drivers in one byte).
const PLANE_DRIVERS_MAX: usize = 8;
const _: () = assert!(PLANE_DRIVERS.len() <= PLANE_DRIVERS_MAX);

impl PlaneLegs {
    /// Keeps `driver`'s handles from bootstrap.
    pub fn keep(&mut self, driver: ServiceId, legs: LegHandles) {
        if let Some(free) = self.legs.iter_mut().find(|kept| kept.0.is_none()) {
            *free = (Some(driver), legs);
        }
    }

    /// The handles `driver`'s own legs are pinned from, if it is kept.
    #[must_use]
    pub fn of(&self, driver: ServiceId) -> Option<&LegHandles> {
        self.legs.iter().find(|kept| kept.0 == Some(driver)).map(|kept| &kept.1)
    }

    /// `driver` came back behind `pair` (init's handles of its new server pair): every handle
    /// kept of it, in every driver's legs, names `pair` from here on. Returns the pair init has
    /// no use for any more and closes: the one `driver`'s previous respawn left (dead now), or
    /// `pair` itself when no kept leg names `driver`. `None`: `pair` took the place of a handle
    /// from bootstrap, which is init's for the boot and not this plan's to close.
    #[must_use]
    pub fn came_back(&mut self, driver: ServiceId, pair: (u32, u32)) -> Option<(u32, u32)> {
        let mut named = false;
        for (_, legs) in self.legs.iter_mut().filter(|kept| kept.0.is_some()) {
            named |= legs.follow(driver, pair);
        }
        if !named {
            return Some(pair);
        }
        if let Some(held) = self.held.iter_mut().find(|held| held.0 == Some(driver)) {
            return Some(core::mem::replace(&mut held.1, pair));
        }
        // One entry per driver and no more drivers than entries: a free one is there.
        if let Some(free) = self.held.iter_mut().find(|held| held.0.is_none()) {
            *free = (Some(driver), pair);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_supervision::{supervision_for, RestartPolicy};
    use crate::service_topology::PLANE_CLIENTS;
    use alloc::vec::Vec;

    /// The drivers the plane arm brings back.
    fn plane_drivers() -> Vec<ServiceId> {
        ServiceId::ALL.into_iter().filter(|id| plane_driver(*id)).collect()
    }

    /// Every combination of the windows a tree can name.
    fn every_tree() -> Vec<PlaneWindows<&'static str>> {
        let mut trees = Vec::new();
        for virtio_net in [None, Some("virtio-net")] {
            for board_mac in [None, Some("mac")] {
                for sdio in [None, Some("sdio-page")] {
                    for simulated_radio in [false, true] {
                        let tree = PlaneWindows { virtio_net, board_mac, sdio, simulated_radio };
                        trees.push(tree);
                    }
                }
            }
        }
        trees
    }

    /// Every driver the topology lists on the net and the SDIO plane comes back, and its policy
    /// asks for it: another one is respawnable by being declared.
    #[test]
    fn every_net_plane_driver_is_respawnable() {
        let drivers: Vec<_> =
            drivers_of(DevicePlane::Net).chain(drivers_of(DevicePlane::Sdio)).collect();
        assert!(drivers.len() >= 4);
        assert_eq!(drivers.len(), plane_drivers().len());
        for driver in drivers {
            assert!(respawnable(driver), "{}", driver.name());
            let policy = supervision_for(driver).map(|(_, restart)| restart);
            assert_eq!(policy, Some(RestartPolicy::OnFailure), "{}", driver.name());
        }
    }

    /// The drivers of a device whose clients have no contract for its return stay down.
    #[test]
    fn test_reject_respawn_of_a_driver_without_a_contract() {
        for id in [ServiceId::Xhcid, ServiceId::Blkd, ServiceId::Gpud, ServiceId::I2cd] {
            assert!(!respawnable(id), "{}", id.name());
        }
    }

    /// Every driver that owns a device has a window of its own, under its class, and holds no
    /// other driver's, whichever devices the tree names; no other service holds any.
    #[test]
    fn a_respawned_net_driver_holds_the_boot_grant_and_nothing_more() {
        let window = |window, class| Holds::Window { window, class };
        for tree in every_tree() {
            let own = [
                (ServiceId::Virtionetd, tree.virtio_net, "device.mmio.net"),
                (ServiceId::Emacd, tree.board_mac, "device.mmio.net"),
                (ServiceId::Sdhostd, tree.sdio, "device.mmio.sdio"),
            ];
            for (driver, named, class) in own {
                let want = named.map_or(Holds::Nothing, |w| window(w, class));
                assert_eq!(plane_holds(driver, &tree), want, "{}", driver.name());
            }
            for other in ServiceId::ALL {
                if !own.iter().any(|(driver, ..)| *driver == other) {
                    let holds = plane_holds(other, &tree);
                    assert!(!matches!(holds, Holds::Window { .. }), "{}", other.name());
                }
            }
        }
        // A plane driver the rule does not know would come back without its device.
        let all = PlaneWindows {
            virtio_net: Some(()),
            board_mac: Some(()),
            sdio: Some(()),
            simulated_radio: true,
        };
        for driver in plane_drivers() {
            assert_ne!(plane_holds(driver, &all), Holds::Nothing, "{}", driver.name());
        }
    }

    /// A driver whose device is behind another driver's bus never holds a window: with the bus
    /// on the machine it runs windowless, without it it does not run — and "windowless" is not
    /// "the tree names no device".
    #[test]
    fn test_reject_a_window_for_a_windowless_driver() {
        assert!(PLANE_CLIENTS.iter().any(|(client, _)| *client == ServiceId::Wifid));
        for (client, bus) in PLANE_CLIENTS {
            assert!(plane_driver(*client), "{} would stay down", client.name());
            for tree in every_tree() {
                let bus_here = drivers_of(*bus)
                    .any(|owner| matches!(plane_holds(owner, &tree), Holds::Window { .. }));
                let want = if bus_here { Holds::Windowless } else { Holds::Nothing };
                assert_eq!(plane_holds(*client, &tree), want, "{}", client.name());
            }
        }
        // Not even a window of the plane it is a driver of: a net device in the tree is not its.
        let net_only =
            PlaneWindows { virtio_net: Some("n"), board_mac: Some("m"), ..PlaneWindows::default() };
        assert_eq!(plane_holds(ServiceId::Wifid, &net_only), Holds::Nothing);
    }

    /// The simulated radio runs where the loader's profile asks for it and nowhere else, whatever
    /// devices the machine has.
    #[test]
    fn test_reject_the_simulated_radio_on_a_machine_that_did_not_ask() {
        for tree in every_tree() {
            let want = if tree.simulated_radio { Holds::Windowless } else { Holds::Nothing };
            assert_eq!(plane_holds(ServiceId::Wlansimd, &tree), want);
        }
    }

    /// What bootstrap keeps for `driver`: a handle per declared leg, numbered from `base`.
    fn kept_of(driver: ServiceId, base: u32) -> LegHandles {
        let mut kept = LegHandles::default();
        for spec in SERVICE_SPECS.iter().filter(|s| s.id == driver) {
            for (n, route) in spec.routes_to.iter().enumerate() {
                kept.keep_request(route.to, Some(base + n as u32));
            }
        }
        kept
    }

    /// The handles init keeps answer every leg of every plane driver; its clients are the harness
    /// and, at most, plane drivers — the only respawnable clients whose kept handles follow.
    #[test]
    fn kept_handles_answer_every_net_driver_leg() {
        for driver in plane_drivers() {
            assert!(kept_of(driver, 60).answers_every_leg_of(driver), "{}", driver.name());
            let clients: Vec<_> = client_legs_of(driver).map(|l| l.client).collect();
            assert!(clients.contains(&ServiceId::SelftestClient), "{}", driver.name());
            for client in clients {
                let follows = !respawnable(client) || plane_driver(client);
                assert!(follows, "{} -> {}", client.name(), driver.name());
            }
        }
        // The pair that makes it matter: each holds a leg to the other.
        let peers = |of| client_legs_of(of).map(|l| l.client).collect::<Vec<_>>();
        assert!(peers(ServiceId::Wifid).contains(&ServiceId::Sdhostd));
        assert!(peers(ServiceId::Sdhostd).contains(&ServiceId::Wifid));
    }

    /// A kept handle follows its target's respawn, in both directions, any number of times; the
    /// pair a respawn leaves is closed by the next one, a pair nobody names at once, and a handle
    /// from bootstrap never.
    #[test]
    fn a_kept_handle_follows_its_targets_respawn() {
        let (host, chip) = (ServiceId::Sdhostd, ServiceId::Wifid);
        let mut legs = PlaneLegs::default();
        for (n, driver) in plane_drivers().into_iter().enumerate() {
            legs.keep(driver, kept_of(driver, 100 + 10 * n as u32));
        }
        let leg = |legs: &PlaneLegs, from, to| legs.of(from).and_then(|kept| kept.request(to));
        let (to_chip, to_host) = (leg(&legs, host, chip), leg(&legs, chip, host));
        let others = |legs: &PlaneLegs| {
            (leg(legs, chip, ServiceId::Netstackd), leg(legs, host, ServiceId::Socd))
        };
        let before = others(&legs);
        assert!(to_chip.is_some() && to_host.is_some());
        assert!(before.0.is_some() && before.1.is_some());

        // The chip's driver comes back twice, then the host's owner, then the chip's again.
        assert_eq!(legs.came_back(chip, (200, 201)), None, "a bootstrap handle is not closed");
        assert_eq!(leg(&legs, host, chip), Some(200));
        assert_eq!(legs.came_back(chip, (202, 203)), Some((200, 201)));
        assert_eq!(leg(&legs, host, chip), Some(202));
        assert_eq!(legs.came_back(host, (300, 301)), None);
        assert_eq!(leg(&legs, chip, host), Some(300));
        assert_eq!(legs.came_back(chip, (204, 205)), Some((202, 203)));
        assert_eq!(legs.came_back(host, (302, 303)), Some((300, 301)));
        assert_eq!((leg(&legs, host, chip), leg(&legs, chip, host)), (Some(204), Some(302)));
        // Nothing else moved, and a driver no kept leg names keeps nothing open in init.
        assert_eq!(legs.came_back(ServiceId::Virtionetd, (400, 401)), Some((400, 401)));
        assert_eq!(legs.came_back(ServiceId::Emacd, (402, 403)), Some((402, 403)));
        assert_eq!(others(&legs), before);
        // A pair kept for a `SharedResponse` leg follows with both halves.
        let mut kept = LegHandles::default();
        kept.keep_pair(chip, Some((1, 2)));
        assert!(kept.follow(chip, (7, 8)) && !kept.follow(host, (9, 10)));
        assert_eq!(kept.pair(chip), Some((7, 8)));
    }

    /// RFC-0112: the plan names every client the fleet declares into windowd — inputd, imed,
    /// execd (their SEND and the shared response RECV), screencapd and memd (their SEND; replies
    /// ride their own inboxes) — and nothing else.
    #[test]
    fn windowd_respawn_repins_every_declared_client_leg() {
        let mut legs: alloc::vec::Vec<(ServiceId, u32, Option<u32>)> =
            client_legs_of(ServiceId::Windowd)
                .map(|l| (l.client, l.slots.send, l.takes_response().then_some(l.slots.recv)))
                .collect();
        legs.sort_by_key(|l| l.0 as usize);
        let mut want = alloc::vec![
            (ServiceId::Inputd, 5, Some(6)),
            (ServiceId::Imed, 6, Some(7)),
            (ServiceId::Execd, 8, Some(9)),
            (ServiceId::Screencapd, 7, None),
            (ServiceId::Memd, 11, None),
        ];
        want.sort_by_key(|l| l.0 as usize);
        assert_eq!(legs, want);
    }

    /// The handles init keeps answer every leg windowd's declaration names — a leg the respawn
    /// could not pin would be a dead route after the restart.
    #[test]
    fn kept_handles_answer_every_windowd_leg() {
        let mut kept = LegHandles::default();
        kept.keep_pair(ServiceId::Gpud, Some((40, 41)));
        kept.keep_pair(ServiceId::Abilitymgr, Some((42, 43)));
        for (n, target) in [
            ServiceId::Bundlemgrd,
            ServiceId::Sessiond,
            ServiceId::Settingsd,
            ServiceId::Imed,
            ServiceId::Clipboardd,
        ]
        .into_iter()
        .enumerate()
        {
            kept.keep_request(target, Some(50 + n as u32));
        }
        assert!(kept.answers_every_leg_of(ServiceId::Windowd));
        assert_eq!(kept.request(ServiceId::Gpud), Some(40), "a pair's request half");
        assert_eq!(kept.request(ServiceId::Imed), Some(53));
    }

    #[test]
    fn test_reject_a_missing_leg_handle() {
        let mut kept = LegHandles::default();
        kept.keep_pair(ServiceId::Gpud, Some((40, 41)));
        kept.keep_pair(ServiceId::Abilitymgr, None);
        assert!(!kept.answers_every_leg_of(ServiceId::Windowd));
    }
}
