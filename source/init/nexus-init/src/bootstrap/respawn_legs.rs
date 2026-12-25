// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What every respawn of a declared service has in common (RFC-0112, RFC-0134): the
//! handles its own legs are pinned from, kept from bootstrap; the declared legs INTO it, pinned
//! again over its clients' dead capabilities; and the last steps before it runs — its place, its
//! class, its time, the durable restart count, the resume. The rules are
//! `crate::respawn_plan`'s; this module applies them.
//! OWNERS: @runtime @reliability
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the plan host-tested (`respawn_plan`); the visible restart lane (windowd), the
//!   net driver's kill lane

use crate::bootstrap::declared_routes::LegEndpoints;
use crate::bootstrap::endpoints::Endpoints;
use crate::bootstrap::helpers::debug_write_bytes;
use crate::bootstrap::persist::SupervisionPersist;
use crate::bootstrap::CtrlChannel;
use crate::respawn_plan::{client_legs_of, LegHandles};
use crate::service_topology::{RouteKind, ServiceId, SERVICE_SPECS};
use nexus_abi::Rights;

impl LegEndpoints for LegHandles {
    fn minted_reply_ep(&self, _id: ServiceId) -> Option<u32> {
        None
    }
    fn server_pair(&self, id: ServiceId) -> Option<(u32, u32)> {
        self.pair(id)
    }
    fn request_ep(&self, _from: ServiceId, to: ServiceId) -> Option<u32> {
        self.request(to)
    }
}

/// The endpoints `server`'s own legs are pinned from, out of bootstrap's table — init keeps
/// every one of these handles for the boot (none is in `close_wired_eps`).
pub(crate) fn keep_legs(eps: &Endpoints, server: ServiceId) -> LegHandles {
    let mut legs = LegHandles::default();
    let routes = SERVICE_SPECS.iter().find(|s| s.id == server).map_or(&[][..], |s| s.routes_to);
    for route in routes {
        match route.kind {
            RouteKind::SharedResponse => legs.keep_pair(route.to, eps.server_pair(route.to)),
            RouteKind::ReplyInbox | RouteKind::PrivateInbox { .. } => {
                legs.keep_request(route.to, eps.request_ep(server, route.to));
            }
        }
    }
    legs
}

/// Pins every declared leg into `server` again over its client's dead capability (REPLACE_DEAD):
/// the SEND half on `req`, a `SharedResponse` leg's RECV half on `rsp`. Returns the legs pinned;
/// a client not running (not in the image) has nothing to pin.
pub(crate) fn repin_clients(
    server: ServiceId,
    channels: &[CtrlChannel],
    req: u32,
    rsp: u32,
) -> usize {
    repin_clients_but(server, channels, req, rsp, |_| false)
}

/// [`repin_clients`] without the clients `waits` names: a client that is down and comes back
/// itself has no process to pin into, and its own respawn pins the leg — from a kept handle that
/// follows `server`'s respawn (`respawn_plan::PlaneLegs`). Naming it a failure here would be a
/// false alarm; any other client that cannot be pinned is still said by name.
pub(crate) fn repin_clients_but(
    server: ServiceId,
    channels: &[CtrlChannel],
    req: u32,
    rsp: u32,
    waits: impl Fn(ServiceId) -> bool,
) -> usize {
    let mut repinned = 0;
    for leg in client_legs_of(server).filter(|leg| !waits(leg.client)) {
        let Some(client) = channels
            .iter()
            .find(|c| ServiceId::from_name(c.svc_name.as_bytes()) == Some(leg.client))
        else {
            continue;
        };
        let pin = |cap: u32, rights: Rights, slot: u32| {
            nexus_abi::cap_transfer_to_slot_replace_dead(client.pid, cap, rights, slot).is_ok()
        };
        let send = pin(req, Rights::SEND, leg.slots.send);
        let recv = !leg.takes_response() || pin(rsp, Rights::RECV, leg.slots.recv);
        if send && recv {
            repinned += 1;
        } else {
            crate::bootstrap::diag::emit_marker_atomic(
                &[
                    b"init: FAIL ",
                    server.name().as_bytes(),
                    b" re-pin client=",
                    client.svc_name.as_bytes(),
                ],
                None,
            );
        }
    }
    repinned
}

/// The last steps of a respawn. A restarted service is the same role: placed, classed and given
/// its time as at boot, before its first run (TASK-0365 P2 — without this it ran on every CPU,
/// and its pool sized itself from them). The restart count is durable BEFORE anyone can observe
/// the new instance (RFC-0087 §2: strict PUT+SYNC, then the resume). `false`: it does not run.
pub(crate) fn place_and_resume(
    name: &str,
    pid: u32,
    persist: Option<&mut SupervisionPersist>,
) -> bool {
    crate::bootstrap::resume::apply_affinity(name, pid);
    crate::bootstrap::resume::apply_qos(name, pid);
    crate::bootstrap::resume::apply_time_right(name, pid);
    if let Some(persist) = persist {
        persist.bump_restart_count(name);
    }
    if nexus_abi::task_resume(pid).is_err() {
        debug_write_bytes(b"init: FAIL respawn resume\n");
        return false;
    }
    true
}
