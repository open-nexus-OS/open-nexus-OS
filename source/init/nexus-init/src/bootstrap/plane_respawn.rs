// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A plane driver's respawn (RFC-0105 §1, RFC-0134, TASK-0377 P2; ADR-0114, TASK-0248
//! P2): one arm for every driver the topology lists on the net and the SDIO plane. The new
//! instance holds what boot gave the first one, by the functions boot calls: the sealed image,
//! its declared slots and legs, and what `respawn_plan::plane_holds` says of the machine's
//! devices — its window, policyd and the page ledger asked again (deny-by-default holds,
//! ADR-0057; the window and the class are boot's, `device_planes::grant_plane_window`), or, for a
//! driver whose device is behind another driver's bus, no window at all. init does not touch the
//! device: it may still run as the dead driver left it, and the memory that one had named to it
//! stays parked in the kernel until the new instance has reset the device and claims it.
//!
//! Two of these drivers hold legs to each other (the SD host's owner and the driver of the
//! function behind it). A leg into the driver that came back is pinned again in its live clients;
//! the handle a client's OWN respawn pins that leg from follows too
//! (`respawn_plan::PlaneLegs::came_back`), so it names the live endpoint whichever of the two
//! comes back, in any order, any number of times.
//!
//! A step that fails leaves the service down, named, never half-granted and running: nothing is
//! granted before the process exists and nothing after it was resumed.
//! OWNERS: @runtime @reliability @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: which drivers, which window or none, which legs, the handles that follow:
//!   host-tested (`respawn_plan`); the kill lane (`init: service restarted name=virtionetd`, the
//!   driver's `found (` line)
//! ADR: docs/adr/0109-a-device-keeps-its-memory-until-its-next-driver-claims-it.md

use crate::bootstrap::core_plane::GrantStats;
use crate::bootstrap::device_planes::grant_plane_window;
use crate::bootstrap::device_tree::VirtioDevices;
use crate::bootstrap::endpoints::Endpoints;
use crate::bootstrap::helpers::debug_write_bytes;
use crate::bootstrap::persist::SupervisionPersist;
use crate::bootstrap::respawn::{reattach_ctrl, RespawnContext};
use crate::bootstrap::{declared_routes, declared_slots, respawn_legs, CtrlChannel};
use crate::os_payload::ENDPOINT_FACTORY_CAP_SLOT;
use crate::respawn_plan::{plane_driver, plane_holds, Holds, PlaneLegs};
use crate::service_topology::{extra_slot, NamedSlot, ServiceId, SERVICE_SPECS};
use nexus_abi::Rights;

/// The request and response queues of a driver (bootstrap mints the same depth).
const QUEUE_DEPTH: usize = 8;

/// What init keeps of bootstrap for the drivers of the net and the SDIO plane.
#[derive(Clone, Copy)]
pub(crate) struct PlanesKept {
    /// The devices the tree named, once, at boot.
    devices: VirtioDevices,
    /// init's exchange with the policy authority.
    pol_route: (u32, u32),
    /// The handles each driver's own legs are pinned from.
    legs: PlaneLegs,
}

impl PlanesKept {
    pub(crate) fn of(eps: &Endpoints, devices: &VirtioDevices, pol_route: (u32, u32)) -> Self {
        let mut legs = PlaneLegs::default();
        for driver in ServiceId::ALL.into_iter().filter(|id| plane_driver(*id)) {
            legs.keep(driver, respawn_legs::keep_legs(eps, driver));
        }
        Self { devices: *devices, pol_route, legs }
    }
}

/// Respawns the plane driver `driver` from boot-held state; the new pid, or `None` (named by the
/// caller; the step by its own line). `down`: the services that wait for their own respawn.
pub(crate) fn respawn_plane_driver(
    ctx: &mut RespawnContext,
    driver: ServiceId,
    down: &[ServiceId],
    persist: Option<&mut SupervisionPersist>,
    channels: &mut [CtrlChannel],
) -> Option<u32> {
    let kept = &ctx.planes;
    let holds = plane_holds(driver, &kept.devices.plane_windows());
    if holds == Holds::Nothing {
        // It never ran on this machine: there is nothing boot gave it.
        return None;
    }
    let legs = *kept.legs.of(driver)?;
    let spec = SERVICE_SPECS.iter().find(|s| s.id == driver)?;
    let (image, stack_pages, global_pointer, name) = ctx.image_for(driver.name())?;
    let at = channels.iter().position(|c| c.svc_name == driver.name())?;
    let birth = nexus_abi::Birth::service();
    let pid = nexus_abi::exec_vmo(image, stack_pages, global_pointer, name, birth).ok()?;
    let ctrl = (channels[at].ctrl_req_parent_slot, channels[at].ctrl_rsp_parent_slot);
    if !reattach_ctrl(pid, ctrl, ctx.stage_fence) {
        return None;
    }
    // What died with the old instance, minted for the new one: its server pair, and by the
    // declaration its reply inbox, its line's endpoint, its doorbells and its timers.
    let mint = || nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, pid, QUEUE_DEPTH);
    let req = mint().ok()?;
    let Ok(rsp) = mint() else {
        let _ = nexus_abi::cap_close(req);
        return None;
    };
    let mut chan = CtrlChannel::new(channels[at].svc_name, pid, ctrl.0, ctrl.1);
    let runs = 'up: {
        let Some(slots) = declared_slots::pin_server_pair(pid, driver, req, rsp) else {
            break 'up false;
        };
        chan.set_recv(driver, slots.recv);
        chan.set_send(driver, slots.send);
        declared_routes::pin_declared_waits(pid, driver);
        declared_routes::wire_declared_legs(pid, spec, &legs, &mut chan);
        // A client that is down and comes back itself has no slot to pin: its own respawn pins
        // this leg, from the handle that follows below.
        let waits = |client| down.contains(&client) && kept.legs.of(client).is_some();
        respawn_legs::repin_clients_but(driver, channels, req, rsp, waits);
        if extra_slot(driver, NamedSlot::DeviceTree).is_some() {
            let tree = nexus_abi::INIT_DEVICE_TREE_SLOT;
            let pinned =
                declared_slots::pin_named(pid, driver, NamedSlot::DeviceTree, tree, Rights::MAP);
            if pinned.is_none() {
                break 'up false;
            }
        }
        // Boot's grant, asked again: a denial is said by the grant itself and leaves the driver
        // down. A windowless driver is granted nothing, here as at boot.
        if matches!(holds, Holds::Window { .. }) {
            let stats = GrantStats::default();
            let granted = grant_plane_window(&stats, kept.pol_route, pid, driver, &kept.devices);
            if !matches!(granted, Ok(true)) {
                debug_write_bytes(b"init: FAIL respawn device grant\n");
                break 'up false;
            }
        }
        respawn_legs::place_and_resume(name, pid, persist)
    };
    // init's handles of the new pair: closed, unless another driver's kept legs name this one —
    // then they stay until its next respawn, and the pair the last one left goes instead.
    let spare = if runs { ctx.planes.legs.came_back(driver, (req, rsp)) } else { Some((req, rsp)) };
    if let Some((old_req, old_rsp)) = spare {
        let _ = nexus_abi::cap_close(old_req);
        let _ = nexus_abi::cap_close(old_rsp);
    }
    if !runs {
        return None;
    }
    channels[at] = chan;
    Some(pid)
}
