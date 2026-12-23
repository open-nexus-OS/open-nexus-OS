// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A net driver's respawn (RFC-0105 §1, RFC-0134, TASK-0377 P2): one arm for every
//! driver the topology lists on the net plane. The new instance holds what boot gave the first
//! one, by the functions boot calls: the sealed image, its declared slots and legs, and the
//! device window — policyd is asked again (deny-by-default holds, ADR-0057), the window and the
//! class are boot's (`device_planes::grant_net_plane`). init does not touch the device: the MAC
//! may still run as the dead driver left it, and the memory that one had named to it stays
//! parked in the kernel until the new instance has reset the device and claims it.
//!
//! A step that fails leaves the service down, named, never half-granted and running: nothing is
//! granted before the process exists and nothing after it was resumed.
//! OWNERS: @runtime @reliability @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: which drivers, which window, which legs: host-tested (`respawn_plan`); the
//!   kill lane (`init: service restarted name=virtionetd`, the driver's `found (` line)
//! ADR: docs/adr/0109-a-device-keeps-its-memory-until-its-next-driver-claims-it.md

use crate::bootstrap::core_plane::GrantStats;
use crate::bootstrap::device_planes::grant_net_plane;
use crate::bootstrap::device_tree::VirtioDevices;
use crate::bootstrap::endpoints::Endpoints;
use crate::bootstrap::helpers::debug_write_bytes;
use crate::bootstrap::persist::SupervisionPersist;
use crate::bootstrap::respawn::{reattach_ctrl, RespawnContext};
use crate::bootstrap::{declared_routes, declared_slots, respawn_legs, CtrlChannel};
use crate::os_payload::ENDPOINT_FACTORY_CAP_SLOT;
use crate::respawn_plan::LegHandles;
use crate::service_topology::{extra_slot, NamedSlot, ServiceId, SERVICE_SPECS};
use nexus_abi::Rights;

/// The request and response queues of a driver (bootstrap mints the same depth).
const QUEUE_DEPTH: usize = 8;

/// What init keeps of bootstrap for the net plane's drivers.
#[derive(Clone, Copy)]
pub(crate) struct NetPlaneKept {
    /// The devices the tree named, once, at boot.
    devices: VirtioDevices,
    /// init's exchange with the policy authority.
    pol_route: (u32, u32),
    virtionetd: LegHandles,
    emacd: LegHandles,
}

impl NetPlaneKept {
    pub(crate) fn of(eps: &Endpoints, devices: &VirtioDevices, pol_route: (u32, u32)) -> Self {
        Self {
            devices: *devices,
            pol_route,
            virtionetd: respawn_legs::keep_legs(eps, ServiceId::Virtionetd),
            emacd: respawn_legs::keep_legs(eps, ServiceId::Emacd),
        }
    }

    fn legs(&self, driver: ServiceId) -> Option<&LegHandles> {
        match driver {
            ServiceId::Virtionetd => Some(&self.virtionetd),
            ServiceId::Emacd => Some(&self.emacd),
            _ => None,
        }
    }
}

/// Respawns the net driver `driver` from boot-held state; the new pid, or `None` (named by the
/// caller; the step by its own line).
pub(crate) fn respawn_net_driver(
    ctx: &RespawnContext,
    driver: ServiceId,
    persist: Option<&mut SupervisionPersist>,
    channels: &mut [CtrlChannel],
) -> Option<u32> {
    let kept = &ctx.net;
    let legs = kept.legs(driver)?;
    let spec = SERVICE_SPECS.iter().find(|s| s.id == driver)?;
    let (image, stack_pages, global_pointer, name) = ctx.image_for(driver.name())?;
    let at = channels.iter().position(|c| c.svc_name == driver.name())?;
    let pid = nexus_abi::exec_vmo(image, stack_pages, global_pointer, name, false).ok()?;
    let ctrl = (channels[at].ctrl_req_parent_slot, channels[at].ctrl_rsp_parent_slot);
    if !reattach_ctrl(pid, ctrl, ctx.stage_fence) {
        return None;
    }
    // What died with the old instance, minted for the new one: its server pair, and by the
    // declaration its reply inbox, its line's endpoint, its doorbell and its timer.
    let mint = || nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, pid, QUEUE_DEPTH);
    let req = mint().ok()?;
    let Ok(rsp) = mint() else {
        let _ = nexus_abi::cap_close(req);
        return None;
    };
    let mut chan = CtrlChannel::new(channels[at].svc_name, pid, ctrl.0, ctrl.1);
    let wired = declared_slots::pin_server_pair(pid, driver, req, rsp).map(|slots| {
        chan.set_recv(driver, slots.recv);
        chan.set_send(driver, slots.send);
        declared_routes::pin_declared_waits(pid, driver);
        declared_routes::wire_declared_legs(pid, spec, legs, &mut chan);
        respawn_legs::repin_clients(driver, channels, req, rsp);
    });
    let _ = nexus_abi::cap_close(req);
    let _ = nexus_abi::cap_close(rsp);
    wired?;
    if extra_slot(driver, NamedSlot::DeviceTree).is_some() {
        let tree = nexus_abi::INIT_DEVICE_TREE_SLOT;
        declared_slots::pin_named(pid, driver, NamedSlot::DeviceTree, tree, Rights::MAP)?;
    }
    // Boot's grant, asked again: a denial is said by the grant itself and leaves the driver down.
    let granted =
        grant_net_plane(&GrantStats::default(), kept.pol_route, pid, driver, &kept.devices);
    if !matches!(granted, Ok(true)) {
        debug_write_bytes(b"init: FAIL respawn device grant\n");
        return None;
    }
    if !respawn_legs::place_and_resume(name, pid, persist) {
        return None;
    }
    channels[at] = chan;
    Some(pid)
}
