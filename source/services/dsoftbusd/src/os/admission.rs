// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Discovery and admission on the loop (RFC-0128 §4/§5, ADR-0107, D2.13–D2.17). The
//! order of an announce is the core's (`Discovery::on_announce`): bounded parse → global bucket
//! → self-certification → admission → peer table; the admission authority behind it is policyd
//! (`OP_REMOTE_EVAL`, right `bus.peer`, the source address as presented), and an unadmitted
//! announce leaves no state. This module turns the outcomes into lines and dials (the lower id
//! of an admitted pair dials the announce's source address), runs the `discovery` and
//! `announce` deadline sources' work (announce to the GROUP only, TTL expiry, backoff ends),
//! and answers a stream's right for the gateway.
//! SECURITY: ids and reasons in lines; the principal is the self-certified (later: the
//! authenticated) device id, never a payload string; policyd unreachable = refused.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the order and its rejects in dsoftbus-core (`tests/discovery_hardening.rs`),
//!   policyd's op (`test_reject_remote_*`); QEMU: `dsoftbusd: peer admitted device=`,
//!   `dsoftbusd: peer refused (acl) device=`, `dsoftbusd: rate-limit active (discovery)`
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use alloc::format;

use dsoftbus_core::discovery::{Admission, Admit, AnnounceOutcome, DeviceId, Refusal, Upsert};
use nexus_net::wire::WireAddr;
use nexus_service_topology::slots::dsoftbusd as topo;

use crate::os::bus_loop::Bus;
use crate::os::net_io::SESSION_PORT;
use crate::os::observability::{line, trace};
use crate::os::{local_calls, sessions};

/// Refusal lines per kind per boot (the counters keep counting).
const REFUSAL_LINES: u32 = 8;

/// policyd as the admission authority.
pub(crate) struct PolicydAdmission;

impl Admission for PolicydAdmission {
    fn decide(&mut self, id: &DeviceId, from: [u8; 4]) -> Admit {
        if right_allowed(id, b"bus.peer", from) {
            Admit::Allow
        } else {
            Admit::Deny
        }
    }
}

/// Whether policyd grants the remote principal `id`, presenting from `source`, the `right`
/// (fails closed: DENY, MALFORMED and an unreachable policyd all refuse).
pub(crate) fn right_allowed(id: &DeviceId, right: &[u8], source: [u8; 4]) -> bool {
    let status = nexus_ipc::policyd::remote_eval_on(
        topo::POLICYD.send,
        topo::REPLY.send,
        topo::REPLY.recv,
        id.as_bytes(),
        right,
        source,
    );
    nexus_ipc::policyd::remote_admits(status)
}

/// Refusal counters (aggregate, never per stranger).
#[derive(Default)]
pub(crate) struct Refusals {
    /// Announces refused by the admission authority.
    pub(crate) acl: u32,
    /// Announces dropped by the global discovery bucket.
    pub(crate) rate: u32,
    /// MSG1s from a source that is no live admitted peer.
    pub(crate) msg1: u32,
    /// obs streams refused for the principal's right / its bucket.
    pub(crate) obs_acl: u32,
    pub(crate) obs_rate: u32,
}

/// One datagram of the discovery socket.
pub(crate) fn on_announce(bus: &mut Bus, now: u64, from: WireAddr, bytes: &[u8]) {
    let Some(disc) = bus.disc.as_mut() else { return };
    match disc.on_announce(now, from.ip, bytes, &mut PolicydAdmission) {
        AnnounceOutcome::Refused { reason: Refusal::Acl, device } => {
            bus.refusals.acl = bus.refusals.acl.saturating_add(1);
            if let (true, Some(id)) = (bus.refusals.acl <= REFUSAL_LINES, device) {
                line(&format!(
                    "dsoftbusd: peer refused (acl) device={} stage=announce",
                    id.as_str()
                ));
            }
        }
        AnnounceOutcome::Refused { reason: Refusal::RateLimited, .. } => {
            bus.refusals.rate = bus.refusals.rate.saturating_add(1);
            if bus.refusals.rate <= REFUSAL_LINES {
                line("dsoftbusd: rate-limit active (discovery)");
            }
        }
        AnnounceOutcome::Refused { .. } => {}
        AnnounceOutcome::Admitted { device, upsert } => {
            if let Upsert::Inserted { evicted } = upsert {
                trace(&format!("dsoftbusd: peer admitted device={}", device.as_str()));
                if let Some(gone) = evicted {
                    sessions::close_peer(bus, &gone);
                }
            }
            sessions::maybe_dial(bus, &device, now);
        }
    }
}

/// The `discovery` and `announce` sources' work: whatever of the schedule, the TTLs and the
/// backoffs is due at `now` (the core moves each source's `next`).
pub(crate) fn on_deadline(bus: &mut Bus, now: u64) {
    let Some(disc) = bus.disc.as_mut() else { return };
    let events = disc.on_deadline(now);
    if events.announce_due {
        announce(bus);
    }
    for gone in &events.expired {
        sessions::close_peer(bus, gone);
        local_calls::fail_waiting(bus, gone);
    }
    for ready in &events.dial_ready {
        sessions::maybe_dial(bus, ready, now);
    }
}

/// One announce of this node, to the group only.
pub(crate) fn announce(bus: &mut Bus) {
    let (Some(disc), Some(me)) = (bus.disc.as_ref(), bus.me.as_ref()) else { return };
    if let Ok(pkt) = disc.announce_packet(SESSION_PORT, me.public(), &[]) {
        let _ = bus.net.send_announce(&pkt);
    }
}
