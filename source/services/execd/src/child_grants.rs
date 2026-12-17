// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Grants-before-resume family — everything execd installs into a
//! child's capability table BETWEEN spawn and `task_resume` (windowd route,
//! payload VMO, per-app event channel, demo.minidump statefs route) plus the
//! shared clone→COPY-transfer→close helper. Split out of `os_lite.rs`
//! (module-size ratchet), same move as `atlas_vmo.rs`. Discipline (#102):
//! every grant lands BEFORE resume; a post-resume transfer races the child's
//! exit (a transfer into a reaped task collapses to EPERM).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers (`execd: apphost windowd route granted`,
//!   `execd: app event channel granted (minted)`, `execd: minidump statefs
//!   route granted`, `APPHOST: *`) + exec-phase crash chain.

use crate::os_lite::route_ctrl;

/// execd's own capability slots holding the windowd client route it DELEGATES to
/// spawned app processes — init pins them there (TASK-0324 P4e-2), execd reads the
/// same declaration; init logs `init: execd windowd slots`.
const APP_WINDOWD_SEND_SLOT: u32 = nexus_service_topology::slots::execd::WINDOWD.send;
const APP_WINDOWD_RECV_SLOT: u32 = nexus_service_topology::slots::execd::WINDOWD.recv;
/// The child slots the app-host expects them in (its fixed constants).
const CHILD_WINDOWD_SEND_SLOT: u32 = nexus_service_topology::slots::app_child::WINDOWD.send;
const CHILD_WINDOWD_RECV_SLOT: u32 = nexus_service_topology::slots::app_child::WINDOWD.recv;
/// The child slot receiving the payload VMO (app-host's fixed constant).
const CHILD_PAYLOAD_SLOT: u32 = nexus_service_topology::slots::app_child::PAYLOAD_VMO;
/// ADR-0042 per-app event channel (init-minted pair; slot-order contract,
/// proven by `init: execd app-event slots send=0xb recv=0xc`): windowd gets
/// a SEND clone (`OP_SURFACE_EVENTS`, cap-move) and delivers input events +
/// surface acks on it; the child gets a RECV clone. Replaces the shared
/// `window_rsp` delivery, which raced with inputd's ack drain (taps were
/// consumed by inputd before the app ever saw them).
// Per-app event channels are minted DYNAMICALLY per launch via init's ctrl
// plane (`@mint-pair`): init — the EndpointFactory holder — mints a fresh
// PRIVATE pair on demand; execd does mint→grant→close (zero cap-table
// accumulation). No static pair, no pool sizing, no slot-order contract —
// the whole "adjust the pool after every feature" class is retired.
/// The child slot receiving the event-channel RECV (app-host's constant).
const CHILD_EVENTS_SLOT: u32 = nexus_service_topology::slots::app_child::EVENTS_RECV;
/// TASK-0049 reanimation: statefs route slots for the `demo.minidump`
/// payload (SSOT: `source/apps/demo-exit0/build.rs` STATEFS_SEND_SLOT /
/// STATEFS_RECV_SLOT). Numerically these overlap CHILD_PAYLOAD_SLOT /
/// CHILD_EVENTS_SLOT, which is safe: those are only ever granted to
/// IMG_APPHOST children, this pair only to IMG_EXIT42 children.
const CHILD_MINIDUMP_STATEFS_SEND_SLOT: u32 =
    nexus_service_topology::slots::app_child::MINIDUMP_STATEFS.send;
/// RECV half of the minidump payload's PRIVATE reply endpoint (see above).
const CHILD_MINIDUMP_STATEFS_RECV_SLOT: u32 =
    nexus_service_topology::slots::app_child::MINIDUMP_STATEFS.recv;
/// SEND half of that endpoint — the cap the payload MOVES with its PUT.
const CHILD_MINIDUMP_REPLY_SEND_SLOT: u32 =
    nexus_service_topology::slots::app_child::MINIDUMP_REPLY_SEND;
/// SEND clone of the child's OWN event channel (it attaches this to windowd
/// itself, nonce-tagged). After the service SEND slots 11..13 (nexus-sdk-routes).
const CHILD_EVENTS_SEND_SLOT: u32 = nexus_service_topology::slots::app_child::EVENTS_SEND;
const CHILD_TIMER_RECV_SLOT: u32 = nexus_service_topology::slots::app_child::TIMER_RECV;
const CHILD_TIMER_SEND_SLOT: u32 = nexus_service_topology::slots::app_child::TIMER_SEND;
/// Hands the child its RECV half of the dedicated event channel (`CHILD_EVENTS_SLOT`) and a
/// SEND clone; returns the SEND half execd KEEPS — the compositor-back notice rides it
/// (RFC-0112). `None` when the grant failed (nothing kept).
pub(crate) fn grant_event_channel(child_pid: u32) -> Option<u32> {
    // Mint a fresh PRIVATE pair via init's ctrl plane (`@mint-pair`); the
    // child gets BOTH halves: RECV→slot 8 (its event inbox) and a SEND clone→
    // slot 14 — the child attaches that to windowd ITSELF, tagged with its
    // nonce (deterministic channel↔surface binding).
    let Some((send_slot, recv_slot)) = route_ctrl(b"@mint-pair") else {
        let _ = nexus_abi::debug_println("execd: FAIL app event channel mint");
        return None;
    };
    // `cap_transfer_to_slot` COPIES, so `grant_clone` closes each clone after the transfer.
    // execd keeps its own SEND half: the pair is minted FOR execd, so it owns the channel, and
    // the owner is no peer of its own endpoint (TASK-0324 P7-b) — the window-close EOF still
    // fires when windowd lets go. The RECV half goes (the child holds the live one).
    let recv_ok = grant_clone(child_pid, recv_slot, nexus_abi::Rights::RECV, CHILD_EVENTS_SLOT);
    let send_ok =
        grant_clone(child_pid, send_slot, nexus_abi::Rights::SEND, CHILD_EVENTS_SEND_SLOT);
    let _ = nexus_abi::cap_close(recv_slot);
    if recv_ok && send_ok {
        let _ = nexus_abi::debug_println("execd: app event channel granted (minted)");
        Some(send_slot)
    } else {
        let _ = nexus_abi::debug_println("execd: FAIL app event channel grant (minted)");
        let _ = nexus_abi::cap_close(send_slot);
        None
    }
}

/// TASK-0324 P7-d: the app's timer-notify endpoint — a fresh private pair, both halves to
/// the child (RECV = a waitset member next to its event channel, SEND = what its kernel
/// timer cap is bound to). The app's clock ticks by a one-shot timer, never a recv timeout.
/// Same lifecycle as the event channel: mint→grant→close.
pub(crate) fn grant_timer_channel(child_pid: u32) {
    let Some((send_slot, recv_slot)) = route_ctrl(b"@mint-pair") else {
        let _ = nexus_abi::debug_println("execd: FAIL app timer channel mint");
        return;
    };
    let recv_ok = grant_clone(child_pid, recv_slot, nexus_abi::Rights::RECV, CHILD_TIMER_RECV_SLOT);
    let send_ok = grant_clone(child_pid, send_slot, nexus_abi::Rights::SEND, CHILD_TIMER_SEND_SLOT);
    let _ = nexus_abi::cap_close(send_slot);
    let _ = nexus_abi::cap_close(recv_slot);
    if !(recv_ok && send_ok) {
        let _ = nexus_abi::debug_println("execd: FAIL app timer channel grant (minted)");
    }
}
/// Moves the payload VMO into the child's fixed payload slot
/// (`CHILD_PAYLOAD_SLOT`, Rights::MAP — `vmo_read` is all the child needs).
pub(crate) fn grant_payload_vmo(child_pid: u32, vmo: u32) {
    match nexus_abi::cap_transfer_to_slot(
        child_pid as nexus_abi::Pid,
        vmo,
        nexus_abi::Rights::MAP,
        CHILD_PAYLOAD_SLOT,
    ) {
        Ok(_) => {
            let _ = nexus_abi::debug_println("execd: app payload granted");
        }
        Err(_) => {
            let _ = nexus_abi::debug_println("execd: FAIL app payload grant");
            let _ = nexus_abi::cap_close(vmo);
        }
    }
}
/// ADR-0042: hands the spawned app process its windowd client route —
/// clones of execd's own granted caps, placed into the child's FIXED slots
/// (the app-host constants). The child retries its first sends bounded, so
/// the transfer landing moments after resume is safe (#123 lesson).
pub(crate) fn grant_windowd_route(child_pid: u32) {
    // `grant_clone` closes its clone after the transfer: the clones used to stay in execd's
    // table, two per launch, pinning windowd's endpoints past its death (RFC-0112).
    let send = grant_clone(
        child_pid,
        APP_WINDOWD_SEND_SLOT,
        nexus_abi::Rights::SEND,
        CHILD_WINDOWD_SEND_SLOT,
    );
    let recv = grant_clone(
        child_pid,
        APP_WINDOWD_RECV_SLOT,
        nexus_abi::Rights::RECV,
        CHILD_WINDOWD_RECV_SLOT,
    );
    if send && recv {
        let _ = nexus_abi::debug_println("execd: apphost windowd route granted");
    } else {
        // Values, not guesses: the probe's send retries will exhaust next.
        let _ = nexus_abi::debug_println("execd: FAIL apphost windowd route grant");
    }
}
/// RFC-0122: the compute broker's SEND, cloned into every app child — a picture is decoded
/// beside the UI thread whatever the app — and the app's JOBS endpoint, a fresh private pair
/// minted like the timer's (mint→grant→close): the broker's events and a file's bytes answer
/// there, never on the event channel, whose only sender is the compositor (RFC-0112). A
/// missing route or pair is not fatal: the app's pictures then show their refusal.
pub(crate) fn grant_pinched_route(child_pid: u32) {
    use nexus_service_topology::slots::{app_child, execd};
    if !grant_clone(child_pid, execd::PINCHED.send, nexus_abi::Rights::SEND, app_child::PINCHED) {
        let _ = nexus_abi::debug_println("execd: FAIL apphost pinched route grant");
    }
    let Some((send_slot, recv_slot)) = route_ctrl(b"@mint-pair") else {
        let _ = nexus_abi::debug_println("execd: FAIL app jobs channel mint");
        return;
    };
    let recv_ok = grant_clone(child_pid, recv_slot, nexus_abi::Rights::RECV, app_child::JOBS.recv);
    let send_ok = grant_clone(child_pid, send_slot, nexus_abi::Rights::SEND, app_child::JOBS.send);
    let _ = nexus_abi::cap_close(send_slot);
    let _ = nexus_abi::cap_close(recv_slot);
    if !(recv_ok && send_ok) {
        let _ = nexus_abi::debug_println("execd: FAIL app jobs channel grant (minted)");
    }
}
/// ADR-0111: the endpoint pair a pushing route's service answers and wakes on — a fresh private
/// pair, both halves to the child (mint→grant→close, like the jobs pair), minted only after the
/// route itself was granted. A failed mint leaves the route: the app-host opens no session
/// without the pair.
pub(crate) fn grant_events_pair(child_pid: u32, svc: &str, pair: nexus_service_topology::SlotPair) {
    use nexus_abi::DebugLine;
    let Some((send_slot, recv_slot)) = route_ctrl(b"@mint-pair") else {
        DebugLine::new().put(b"execd: FAIL app events pair mint svc=").str(svc).emit();
        return;
    };
    let recv_ok = grant_clone(child_pid, recv_slot, nexus_abi::Rights::RECV, pair.recv);
    let send_ok = grant_clone(child_pid, send_slot, nexus_abi::Rights::SEND, pair.send);
    let _ = nexus_abi::cap_close(send_slot);
    let _ = nexus_abi::cap_close(recv_slot);
    let head: &[u8] = if recv_ok && send_ok {
        b"execd: app events pair granted svc="
    } else {
        b"execd: FAIL app events pair grant svc="
    };
    DebugLine::new().put(head).str(svc).emit();
}
/// TASK-0049 reanimation: grants the statefsd route into a `demo.minidump`
/// child (payload SSOT `source/apps/demo-exit0/build.rs`) so the payload
/// can PUT its own dump before `exit(42)`.
///
/// TASK-0054C P2-f: the child used to get a RECV clone of statefsd's OWN response queue and
/// send cap-less — it was one of the three clients that kept statefsd answering cap-less
/// senders at all. It now gets a PRIVATE endpoint minted the same way the app event and timer
/// channels are (`@mint-pair`, mint→grant→close): RECV to wait on, SEND to move with the PUT.
/// The payload needs no new instructions for it — its message header is built at compile time,
/// so the moved slot number and the CAP_MOVE flag are constants in the generated image.
pub(crate) fn grant_minidump_statefs_route(child_pid: u32) {
    let Some((statefs_send, _)) = route_ctrl(b"statefsd") else {
        let _ = nexus_abi::debug_println("execd: FAIL minidump statefs route");
        return;
    };
    let send_ok = grant_clone(
        child_pid,
        statefs_send,
        nexus_abi::Rights::SEND,
        CHILD_MINIDUMP_STATEFS_SEND_SLOT,
    );
    let Some((reply_send, reply_recv)) = route_ctrl(b"@mint-pair") else {
        let _ = nexus_abi::debug_println("execd: FAIL minidump reply mint");
        return;
    };
    let recv_ok = grant_clone(
        child_pid,
        reply_recv,
        nexus_abi::Rights::RECV,
        CHILD_MINIDUMP_STATEFS_RECV_SLOT,
    );
    let reply_ok =
        grant_clone(child_pid, reply_send, nexus_abi::Rights::SEND, CHILD_MINIDUMP_REPLY_SEND_SLOT);
    let _ = nexus_abi::cap_close(reply_send);
    let _ = nexus_abi::cap_close(reply_recv);
    if send_ok && recv_ok && reply_ok {
        let _ = nexus_abi::debug_println("execd: minidump statefs route granted");
    } else {
        let _ = nexus_abi::debug_println("execd: FAIL minidump statefs grant");
    }
}
/// Clones `src_slot` and transfers the clone into the child's `child_slot`
/// with `rights`; returns whether the grant landed.
pub(crate) fn grant_clone(
    child_pid: u32,
    src_slot: u32,
    rights: nexus_abi::Rights,
    child_slot: u32,
) -> bool {
    // `cap_transfer_to_slot` COPIES, so close execd's clone after the transfer
    // — otherwise execd accumulates a live cap per grant (RFC-0079: a retained
    // SEND cap to a child's event channel keeps the last-sender scan non-zero
    // and the window-close EOF never fires).
    let Ok(clone) = nexus_abi::cap_clone(src_slot) else {
        return false;
    };
    let ok =
        nexus_abi::cap_transfer_to_slot(child_pid as nexus_abi::Pid, clone, rights, child_slot)
            .is_ok();
    let _ = nexus_abi::cap_close(clone);
    ok
}
