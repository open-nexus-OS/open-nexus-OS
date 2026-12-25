// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Supervised-restart storm proof (TASK-0049B PR-B3b/B3c, RFC-0087
//! §2/§3). Three crash→re-resolve→open cycles against pinched with client
//! slot hygiene (previous SEND cap closed after each re-resolve — the
//! consumer half of the no-rights-drift invariant), then a restart-counter
//! truth assert against init's persisted `/state/init/restarts/pinched`
//! record (`SELFTEST: crash-loop count ok`); a non-zero baseline on a
//! keep-blk boot is the cross-boot persistence proof
//! (`SELFTEST: crash-loop persist ok`).
//! OWNERS: @runtime @reliability
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU end phase (just test-os, full/headless/smp1) +
//!   keep-blk double-boot lane.
//! ADR: docs/adr/0057-service-restart-capability-re-resolve.md

use crate::markers::emit_line;

/// TASK-0049B PR-B3b: real-service restart E2E (ADR-0057, standing — ADR-0048 doctrine).
/// Crashes pinched via the identity-gated `OP_SELFTEST_CRASH`, then re-resolves the route —
/// the ask parks until init's supervision has restarted and re-provisioned it — and proves
/// the NEW instance answers by opening a session with it. No yield and no deadline: every
/// wait ends by an answer or a death.
pub(crate) fn restart_proof() {
    use pinched::protocol as pn;
    const CYCLES: u32 = 3;

    // Restart-counter baseline (RFC-0087 §2 persistence): read init's
    // record BEFORE the storm; a non-zero baseline means this is the second
    // keep-blk boot — the cross-boot persistence proof.
    let count_before = restart_count("pinched");
    if count_before > 0 {
        emit_line(crate::markers::M_SELFTEST_CRASH_LOOP_PERSIST_OK);
    }

    // Restart storm: CYCLES identical crash→re-resolve→open rounds. Slot
    // hygiene is part of the proof — the client closes its previous SEND
    // cap once a re-resolve hands out a fresh one (a client that hoards
    // dead-endpoint caps is the drift the resource discipline forbids).
    let mut prev_send: Option<u32> = None;
    for _cycle in 0..CYCLES {
        let Some(send_slot) = resolve("pinched", &mut prev_send) else {
            emit_line(crate::markers::M_SELFTEST_SERVICE_RESTART_FAIL);
            return;
        };
        // The crash request has no answer: it is queued, or the instance was already gone.
        let _ =
            nexus_ipc::exchange::send_request(send_slot, &pn::encode_bare(pn::OP_SELFTEST_CRASH));
        // The SUPERVISED comeback, by events only: init parks a route ask for a service it
        // knows is down and answers it when the new instance stands; a session's open is
        // answered by the new instance or ended by the death of the one it reached (the old
        // one, when the ask overtook init's notice of the exit: the open went into a queue
        // that died with it, and the session's endpoint lost its last sender). A refused ask
        // (the supervisor gave the service up) is the failure, said at once.
        loop {
            let Some(send_slot) = resolve("pinched", &mut prev_send) else {
                emit_line(crate::markers::M_SELFTEST_SERVICE_RESTART_FAIL);
                return;
            };
            if let Some(session) = super::pinched_session::Session::open_on(send_slot) {
                session.end();
                break;
            }
        }
    }
    emit_line(crate::markers::M_SELFTEST_SERVICE_RESTART_OK);

    // Counter assert: init must have persisted exactly CYCLES bumps.
    let count_after = restart_count("pinched");
    if count_after == count_before + CYCLES {
        emit_line(crate::markers::M_SELFTEST_CRASH_LOOP_COUNT_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_CRASH_LOOP_COUNT_FAIL);
    }
}

/// Asks init for the route to `service` (the ask parks while the service is down) and keeps the
/// client's table clean: the previous SEND capability is closed once a fresh one is handed
/// out — a client hoarding capabilities to dead endpoints is the drift the proof forbids.
pub(crate) fn resolve(service: &str, prev_send: &mut Option<u32>) -> Option<u32> {
    use nexus_ipc::route::{self, NonceMismatchBudget, RouteRetryOutcome};
    let RouteRetryOutcome::Success { send_slot, .. } =
        route::route_with_nonce(service.as_bytes(), NonceMismatchBudget::new(64))
    else {
        return None;
    };
    if let Some(old) = prev_send.replace(send_slot) {
        if old != send_slot {
            let _ = nexus_abi::cap_close(old);
        }
    }
    Some(send_slot)
}

/// Reads init's persisted restart counter of `service` (0 when absent or on
/// any wire trouble — the count assert then fails loudly downstream).
pub(crate) fn restart_count(service: &str) -> u32 {
    use crate::os_lite::services::statefs::statefs_send_recv;
    use statefs::protocol as proto;
    let Ok(client) = crate::os_lite::ipc::routing::route_with_retry("statefsd") else {
        return 0;
    };
    let key = crate::os_lite::alloc::format!("/state/init/restarts/{service}");
    let Ok(req) = proto::encode_key_only_request(proto::OP_GET, &key) else {
        return 0;
    };
    let Ok(rsp) = statefs_send_recv(&client, &req) else {
        return 0;
    };
    proto::decode_get_response(&rsp)
        .ok()
        .filter(|v| v.len() == 4)
        .map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
        .unwrap_or(0)
}
