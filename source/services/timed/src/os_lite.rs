// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: os-lite runtime backend for timed daemon request handling
//! OWNERS: @runtime
//! PUBLIC API: service_main_loop(), TimedResult, TimedError, ReadyNotifier
//! DEPENDS_ON: nexus-abi IPC syscalls, nexus-ipc server transport, timed::TimerRegistry
//! INVARIANTS:
//! - ready marker emits once only after route/server are available
//! - timer registration rejects are deterministic and bounded
//! - shared-inbox routing replies are nonce-correlated and bounded

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use nexus_abi::{debug_putc, nsec};
use nexus_ipc::route::{self, NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::service_loop::{DeadlineKind, DeadlineSource, Request, Responder, ServiceLoop};
use nexus_ipc::ReplyCap;
use nexus_ipc::{KernelServer, Server as _, Wait};
use nexus_metrics::client::MetricsClient;
use nexus_service_topology::SlotPair;

use crate::protocol::*;
use crate::sleepers::Sleepers;
use crate::{coalesced_deadline, RegisterReject, TimerRegistry};

/// RFC-0076 wall-clock anchor: `epoch_at_anchor + (mono_now − mono_at_anchor)`.
/// `None` until the goldfish RTC was read successfully (honest unavailability).
struct WallclockAnchor {
    epoch_ns: u64,
    mono_ns: u64,
}

/// Policy-gated `device.mmio.rtc` grant lands here (init, fixed slot — the
/// same deterministic slot every MMIO owner uses).
const RTC_MMIO_CAP_SLOT: u32 = nexus_service_topology::DEVICE_MMIO_SLOT;
/// Per-process VA for the RTC window (4 KiB, USER|RW, never exec).

fn try_anchor(anchor: &mut Option<WallclockAnchor>) {
    if anchor.is_some() {
        return;
    }
    let Ok(epoch_ns) = rtc_goldfish::read_epoch_ns(RTC_MMIO_CAP_SLOT) else {
        return;
    };
    let Ok(mono_ns) = nsec() else {
        return;
    };
    *anchor = Some(WallclockAnchor { epoch_ns, mono_ns });
    emit_line("timed: walltime anchored");
}

fn walltime_now(anchor: &Option<WallclockAnchor>) -> Option<u64> {
    let a = anchor.as_ref()?;
    let now = nsec().ok()?;
    Some(a.epoch_ns.saturating_add(now.saturating_sub(a.mono_ns)))
}

static READY_MARKER_EMITTED: AtomicBool = AtomicBool::new(false);
static REGISTER_ALLOW_AUDIT_EMITTED: AtomicBool = AtomicBool::new(false);

/// Main timed service loop.
pub fn service_main_loop(notifier: ReadyNotifier) -> TimedResult<()> {
    let server = match route_timed_blocking() {
        Some(v) => v,
        None => return Err(TimedError::Ipc("route failed")),
    };
    notifier.notify();
    if !READY_MARKER_EMITTED.swap(true, Ordering::Relaxed) {
        let _ = nexus_service_entry::ready("timed: ready");
    }
    let registry = TimerRegistry::new();
    // RFC-0076: anchor the wall clock from the goldfish RTC (policy-gated
    // MMIO grant). Best-effort at start; re-tried on each walltime request
    // while unanchored — unavailability stays honest, never fatal.
    let mut wall_anchor: Option<WallclockAnchor> = None;
    try_anchor(&mut wall_anchor);

    nexus_abi::service_verdict_flush("timed");
    // The loop serves the routed (or declared fallback) pair; a disconnected or defective
    // endpoint ends the service with one line.
    let (recv_slot, send_slot) = server.slots();
    let mut state = State { server, registry, wall_anchor, sleepers: Sleepers::new() };
    ServiceLoop::new("timed", SlotPair::new(send_slot, recv_slot), on_request)
        .with_deadlines(
            nexus_service_topology::slots::timed::TIMER,
            // The wake a client asked for (already coalesced by its QoS window): timed's own
            // protocol deadline, run exactly when due.
            [DeadlineSource {
                kind: DeadlineKind::Protocol,
                slack_ns: 0,
                next: |s: &State| s.sleepers.next_wake(),
                run: wake_sleepers,
            }],
        )
        .run(&mut state)
}

/// Who a held sleep answers: the reply capability it moved, or (the bring-up form) the
/// server's SEND half.
enum Waiter {
    Cap(ReplyCap),
    CapLess,
}

fn answer(server: &KernelServer, who: Waiter, rsp: &[u8]) {
    match who {
        Waiter::Cap(cap) => {
            let _ = cap.reply_and_close(rsp);
        }
        Waiter::CapLess => {
            let _ = server.send(rsp, Wait::Blocking);
        }
    }
}

/// The loop's deadline fired: every sleeper whose wake has come is answered.
fn wake_sleepers(state: &mut State, now_ns: u64) {
    let server = &state.server;
    state.sleepers.wake_due(now_ns, |nonce, who| {
        answer(server, who, &rsp_sleep(STATUS_OK, nonce, now_ns));
    });
}

/// What the loop's request handler works on.
struct State {
    /// The cap-less answer (the bring-up form): sent on the server's SEND half.
    server: KernelServer,
    registry: TimerRegistry,
    wall_anchor: Option<WallclockAnchor>,
    /// `OP_SLEEP_UNTIL` callers held until their wake (bounded).
    sleepers: Sleepers<Waiter>,
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    if header_ok(request.frame) && request.frame[3] == OP_SLEEP_UNTIL {
        sleep_until(state, request.frame, responder);
        return;
    }
    let rsp = handle_frame(
        &mut state.registry,
        &mut state.wall_anchor,
        request.sender_service_id,
        request.frame,
    );
    if !responder.reply(&rsp) {
        let _ = state.server.send(&rsp, Wait::Blocking);
    }
}

fn handle_frame(
    registry: &mut TimerRegistry,
    wall_anchor: &mut Option<WallclockAnchor>,
    sender_service_id: u64,
    frame: &[u8],
) -> Vec<u8> {
    let op = frame.get(3).copied().unwrap_or(0);
    let nonce = read_u32(frame, 4).unwrap_or(0);
    if !header_ok(frame) {
        return rsp_status(op, STATUS_MALFORMED, nonce);
    }

    match op {
        OP_REGISTER => handle_register(registry, sender_service_id, frame),
        OP_CANCEL => handle_cancel(registry, sender_service_id, frame),
        OP_GET_WALLTIME => handle_walltime(wall_anchor, frame),
        _ => rsp_status(op, STATUS_MALFORMED, nonce),
    }
}

fn handle_register(registry: &mut TimerRegistry, sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    if frame.len() != REGISTER_REQ_LEN {
        emit_register_audit("deny", "malformed");
        return rsp_status(OP_REGISTER, STATUS_MALFORMED, read_u32(frame, 4).unwrap_or(0));
    }
    let nonce = read_u32(frame, 4).unwrap_or(0);
    let qos_raw = frame[8];
    let deadline_ns = read_u64(frame, 10).unwrap_or(0);
    let Some(coalesced_ns) = coalesced_deadline(deadline_ns, qos_raw) else {
        emit_register_audit("deny", "invalid_args");
        return rsp_register(STATUS_INVALID_ARGS, nonce, 0, 0);
    };
    match registry.register(sender_service_id, coalesced_ns) {
        Ok(id) => {
            let delta_ns = coalesced_ns.saturating_sub(deadline_ns);
            metrics_hist_coalesce_delta(delta_ns);
            if !REGISTER_ALLOW_AUDIT_EMITTED.swap(true, Ordering::Relaxed) {
                emit_register_audit("allow", "applied");
            }
            rsp_register(STATUS_OK, nonce, id, coalesced_ns)
        }
        Err(RegisterReject::OverLimit) | Err(RegisterReject::NoSpace) => {
            emit_register_audit("deny", "over_limit");
            rsp_register(STATUS_OVER_LIMIT, nonce, 0, 0)
        }
    }
}

fn handle_cancel(registry: &mut TimerRegistry, sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    if frame.len() != CANCEL_REQ_LEN {
        return rsp_status(OP_CANCEL, STATUS_MALFORMED, read_u32(frame, 4).unwrap_or(0));
    }
    let nonce = read_u32(frame, 4).unwrap_or(0);
    let timer_id = read_u32(frame, 8).unwrap_or(0);
    if registry.cancel(sender_service_id, timer_id) {
        rsp_status(OP_CANCEL, STATUS_OK, nonce)
    } else {
        rsp_status(OP_CANCEL, STATUS_NOT_FOUND, nonce)
    }
}

fn header_ok(frame: &[u8]) -> bool {
    frame.len() >= MIN_FRAME_LEN && frame[0] == MAGIC0 && frame[1] == MAGIC1 && frame[2] == VERSION
}

/// `OP_SLEEP_UNTIL`: a refusal or a deadline already passed is answered at once; otherwise
/// the caller is held and answered when the loop's deadline fires (TASK-0370 P0: no spin).
fn sleep_until(state: &mut State, frame: &[u8], responder: &mut Responder<'_>) {
    let nonce = read_u32(frame, 4).unwrap_or(0);
    let now = nsec().ok();
    let verdict = match (frame.len() == SLEEP_REQ_LEN, now) {
        (false, _) => Err(rsp_sleep(STATUS_MALFORMED, nonce, 0)),
        (true, None) => Err(rsp_sleep(STATUS_INTERNAL, nonce, 0)),
        (true, Some(now)) => {
            let deadline_ns = read_u64(frame, 10).unwrap_or(0);
            match coalesced_deadline(deadline_ns, frame[8]) {
                None => Err(rsp_sleep(STATUS_INVALID_ARGS, nonce, 0)),
                Some(at) if at > now.saturating_add(crate::MAX_SLEEP_NS) => {
                    Err(rsp_sleep(STATUS_INVALID_ARGS, nonce, now))
                }
                Some(at) if at <= now => Err(rsp_sleep(STATUS_OK, nonce, now)),
                Some(at) => Ok(at),
            }
        }
    };
    let wake_ns = match verdict {
        Ok(at) => at,
        Err(rsp) => {
            if !responder.reply(&rsp) {
                let _ = state.server.send(&rsp, Wait::Blocking);
            }
            return;
        }
    };
    let who = responder.take_cap().map_or(Waiter::CapLess, Waiter::Cap);
    if let Err(who) = state.sleepers.hold(wake_ns, nonce, who) {
        answer(&state.server, who, &rsp_sleep(STATUS_OVER_LIMIT, nonce, now.unwrap_or(0)));
    }
}

/// `OP_GET_WALLTIME` (RFC-0076): `[T, M, ver, 4, nonce:u32]` →
/// `[T, M, ver, 4|0x80, status, nonce:u32, epoch_ns:u64]`.
fn handle_walltime(wall_anchor: &mut Option<WallclockAnchor>, frame: &[u8]) -> Vec<u8> {
    let nonce = read_u32(frame, 4).unwrap_or(0);
    if frame.len() != WALLTIME_REQ_LEN {
        return rsp_walltime(STATUS_MALFORMED, nonce, 0);
    }
    // Late anchor (RTC grant may land after boot-time first try).
    try_anchor(wall_anchor);
    match walltime_now(wall_anchor) {
        Some(epoch_ns) => rsp_walltime(STATUS_OK, nonce, epoch_ns),
        None => rsp_walltime(STATUS_UNAVAILABLE, nonce, 0),
    }
}

fn rsp_walltime(status: u8, nonce: u32, epoch_ns: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(17);
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(OP_GET_WALLTIME | OP_RESPONSE);
    out.push(status);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&epoch_ns.to_le_bytes());
    out
}

fn route_timed_blocking() -> Option<KernelServer> {
    if let Some((send_slot, recv_slot)) = route_blocking(b"timed") {
        return KernelServer::new_with_slots(recv_slot, send_slot).ok();
    }
    // Routing budget expired (slow boots — e.g. the virgl GPU bringup delays
    // init's wiring past the 2s budget). Fall back to the deterministic slots
    // init wires via cap_transfer (recv=3, send=4 — same order as metricsd).
    emit_line("timed: route fallback slots");
    KernelServer::new_with_slots(
        nexus_service_topology::slots::timed::SERVER.recv,
        nexus_service_topology::slots::timed::SERVER.send,
    )
    .ok()
}

fn route_blocking(name: &[u8]) -> Option<(u32, u32)> {
    match route::route_with_nonce(name, NonceMismatchBudget::new(64)) {
        RouteRetryOutcome::Success { send_slot, recv_slot } => Some((send_slot, recv_slot)),
        _ => None,
    }
}

fn read_u32(frame: &[u8], offset: usize) -> Option<u32> {
    let bytes = frame.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(frame: &[u8], offset: usize) -> Option<u64> {
    let bytes = frame.get(offset..offset + 8)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn rsp_status(op: u8, status: u8, nonce: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(op | OP_RESPONSE);
    out.push(status);
    out.extend_from_slice(&nonce.to_le_bytes());
    out
}

fn rsp_register(status: u8, nonce: u32, timer_id: u32, coalesced_ns: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(21);
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(OP_REGISTER | OP_RESPONSE);
    out.push(status);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&timer_id.to_le_bytes());
    out.extend_from_slice(&coalesced_ns.to_le_bytes());
    out
}

fn rsp_sleep(status: u8, nonce: u32, wake_ns: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(17);
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(OP_SLEEP_UNTIL | OP_RESPONSE);
    out.push(status);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&wake_ns.to_le_bytes());
    out
}

fn emit_line(message: &str) {
    // RFC-0068: fold routine markers into recall (interactive); failures & proof print raw.
    // One atomic `debug_write` (via `debug_println`, which also owns the verdict
    // folding): the per-byte `debug_putc` fallback tears mid-line against the
    // kernel's locked log records and DROPS the tail — a torn ready marker is a
    // red ladder gate.
    let _ = nexus_abi::debug_println(message);
}

fn emit_register_audit(decision: &str, reason: &str) {
    emit_line_no_nl("timed: audit register decision=");
    for b in decision.as_bytes() {
        let _ = debug_putc(*b);
    }
    emit_line_no_nl(" reason=");
    for b in reason.as_bytes() {
        let _ = debug_putc(*b);
    }
    let _ = debug_putc(b'\n');
}

fn emit_line_no_nl(message: &str) {
    for b in message.as_bytes() {
        let _ = debug_putc(*b);
    }
}

fn metrics_hist_coalesce_delta(delta_ns: u64) {
    let Ok(metrics) = MetricsClient::new() else {
        return;
    };
    let _ = metrics.hist_observe("timed.coalesce.delta_ns", b"svc=timed\n", delta_ns);
}

/// Result type for timed service operations.
pub type TimedResult<T> = Result<T, TimedError>;

/// Errors returned by timed service loop.
#[derive(Debug)]
pub enum TimedError {
    Ipc(&'static str),
}

impl core::fmt::Display for TimedError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ipc(msg) => write!(f, "ipc: {}", msg),
        }
    }
}

/// Notifies init when timed has started.
pub struct ReadyNotifier(Box<dyn FnOnce() + Send>);

impl ReadyNotifier {
    pub fn new<F>(func: F) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self(Box::new(func))
    }

    pub fn notify(self) {
        (self.0)();
    }
}
