// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: windowd's legs and its respawn (RFC-0112, amendment 2026-11-02; TASK-0348 Phase 6).
//! windowd's own legs are its declaration, pinned by ONE path at boot and at a respawn
//! (`wire_windowd_legs` → `declared_routes::wire_declared_legs`): the endpoints come from
//! bootstrap's table at boot and from the handles init keeps of it afterwards
//! (`respawn_plan::LegHandles`). A respawn re-executes the sealed image, mints what died with
//! the old instance — its request (32) and response (8) endpoints, its reply inbox, its timer
//! and its two watch channels (the declared waits) —, pins its legs, drops the answers still
//! queued for the dead instance (gpud's, abilitymgr's: they would be the new one's first
//! frames), re-pins every declared leg INTO windowd (`respawn_plan::client_legs_of`) over the
//! clients' dead capabilities with REPLACE_DEAD, places it on cpu0 like boot, resumes it, and
//! tells execd — the parent of every app — that the compositor is back.
//! OWNERS: @runtime @reliability @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the plan host-tested (`respawn_plan`); the visible restart lane
//!   (`init: service restarted name=windowd`, `windowd: restarted (ghosts=`)
//! RFC: docs/rfcs/RFC-0112-a-services-death-is-a-re-resolve-for-its-clients-the-compositors-restart.md

use crate::bootstrap::declared_routes::{self, LegEndpoints};
use crate::bootstrap::endpoints::Endpoints;
use crate::bootstrap::helpers::debug_write_bytes;
use crate::bootstrap::respawn::RespawnContext;
use crate::bootstrap::{declared_slots, respawn_legs, CtrlChannel};
use crate::os_payload::ENDPOINT_FACTORY_CAP_SLOT;
use crate::respawn_plan::LegHandles;
use crate::service_topology::ServiceId;

/// windowd's request queue (bootstrap mints the same depth).
const REQUEST_DEPTH: usize = 32;
/// windowd's shared response endpoint.
const RESPONSE_DEPTH: usize = 8;
/// Answers drained from one response endpoint at most (bounded: its queue's depth is far less).
const DRAIN_MAX: usize = 64;

/// What init keeps of bootstrap for windowd's respawn: the endpoints its legs are pinned from
/// and execd's request endpoint (the compositor-back notice).
#[derive(Clone, Copy)]
pub(crate) struct WindowdKept {
    legs: LegHandles,
    execd_req: Option<u32>,
}

impl WindowdKept {
    pub(crate) fn of(eps: &Endpoints) -> Self {
        let execd_req = eps.server_pair(ServiceId::Execd).map(|(req, _)| req);
        Self { legs: respawn_legs::keep_legs(eps, ServiceId::Windowd), execd_req }
    }
}

/// Pins windowd's declared legs into `pid` — at boot from bootstrap's table, at a respawn from
/// the kept handles: one path (RFC-0112). Every leg is in windowd's `ServiceSpec`.
pub(crate) fn wire_windowd_legs(pid: u32, legs: &impl LegEndpoints, chan: &mut CtrlChannel) {
    if let Some(spec) = crate::service_topology::spec_for(b"windowd") {
        declared_routes::wire_declared_legs(pid, spec, legs, chan);
    }
}

/// Respawns windowd from boot-held state; the new pid, or `None` (named by the caller).
pub(crate) fn respawn_windowd(
    ctx: &RespawnContext,
    persist: Option<&mut crate::bootstrap::persist::SupervisionPersist>,
    channels: &mut [CtrlChannel],
) -> Option<u32> {
    let kept = &ctx.windowd;
    let (image, stack_pages, global_pointer, name) = ctx.image_for("windowd")?;
    let at = channels.iter().position(|c| c.svc_name == "windowd")?;
    let birth = nexus_abi::Birth::service();
    let pid = nexus_abi::exec_vmo(image, stack_pages, global_pointer, name, birth).ok()?;
    let (ctrl_req, ctrl_rsp) =
        (channels[at].ctrl_req_parent_slot, channels[at].ctrl_rsp_parent_slot);
    if !crate::bootstrap::respawn::reattach_ctrl(pid, (ctrl_req, ctrl_rsp), ctx.stage_fence) {
        return None;
    }
    // What died with the old instance, minted for the new one.
    let req =
        nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, pid, REQUEST_DEPTH).ok()?;
    let rsp = nexus_abi::ipc_endpoint_create_for(ENDPOINT_FACTORY_CAP_SLOT, pid, RESPONSE_DEPTH)
        .ok()
        .or_else(|| {
            let _ = nexus_abi::cap_close(req);
            None
        })?;
    let mut chan = CtrlChannel::new("windowd", pid, ctrl_req, ctrl_rsp);
    let wired = declared_slots::pin_server_pair(pid, ServiceId::Windowd, req, rsp).map(|slots| {
        chan.set_recv(ServiceId::Windowd, slots.recv);
        chan.set_send(ServiceId::Windowd, slots.send);
        declared_routes::pin_declared_waits(pid, ServiceId::Windowd);
        wire_windowd_legs(pid, &kept.legs, &mut chan);
    });
    // The answers the dead instance never read would be the new one's first frames.
    for target in [ServiceId::Gpud, ServiceId::Abilitymgr] {
        if let Some((_, response)) = kept.legs.pair(target) {
            drain_stale(response);
        }
    }
    // Every declared leg into windowd, over its client's dead capability.
    let repinned =
        wired.map_or(0, |()| respawn_legs::repin_clients(ServiceId::Windowd, channels, req, rsp));
    let _ = nexus_abi::cap_close(req);
    let _ = nexus_abi::cap_close(rsp);
    wired?;
    if !respawn_legs::place_and_resume(name, pid, persist) {
        return None;
    }
    channels[at] = chan;
    crate::bootstrap::diag::emit_marker_atomic(
        &[b"init: windowd re-pinned (clients=0x"],
        Some(repinned as u64),
    );
    notify_execd(kept.execd_req);
    Some(pid)
}

/// Drops what waits on a response endpoint init reads with windowd (no frame of it is init's);
/// a capability a dropped answer moved goes with it.
fn drain_stale(response: u32) {
    let mut buf = [0u8; 64];
    for _ in 0..DRAIN_MAX {
        let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
        let flags = nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_TRUNCATE;
        if nexus_abi::ipc_recv_v1(response, &mut hdr, &mut buf, flags, 0).is_err() {
            return;
        }
        if hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE != 0 {
            let _ = nexus_abi::cap_close(hdr.src);
        }
    }
}

/// Tells execd the compositor is back — one-way (`nexus_wire::execd::OP_COMPOSITOR_BACK`).
fn notify_execd(execd_req: Option<u32>) {
    let Some(slot) = execd_req else { return };
    let frame = nexus_wire::execd::encode_compositor_back();
    let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, frame.len() as u32);
    if nexus_abi::ipc_send_v1(slot, &hdr, &frame, nexus_abi::IPC_SYS_NONBLOCK, 0).is_err() {
        debug_write_bytes(b"init: FAIL compositor back to execd (send)\n");
    }
}
