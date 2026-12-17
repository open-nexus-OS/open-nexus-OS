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
use nexus_service_topology::{slots, SlotPair};

use crate::awaiters::{Awaiters, Verdict};
use crate::protocol::*;
use crate::sleepers::Sleepers;
use crate::wall::{AppliedKind, SetError, Source, WallClock};
use crate::{coalesced_deadline, ClockStateRsp, RegisterReject, SetWalltimeRsp, TimerRegistry};

/// The most `timed: set refused` lines of one boot; further refusals are counted, not printed.
const MAX_REFUSED_LINES: u32 = 16;

/// The wall clock and what its lines already said (RFC-0131). timed holds no hardware: time
/// enters through `OP_SET_WALLTIME` only.
struct Clock {
    wall: WallClock,
    /// Refused sets this boot (saturating); the first `MAX_REFUSED_LINES` print a line.
    refused: u32,
    denied_line: bool,
}

/// policyd's verdict on `time.set` for the requester; anything but an allow — including an
/// unreachable authority — is a denial.
fn may_set_time(sender_service_id: u64) -> bool {
    let decision = nexus_ipc::policyd::check_cap_on(
        slots::timed::POLICYD.send,
        slots::timed::REPLY.send,
        slots::timed::REPLY.recv,
        sender_service_id,
        b"time.set",
    );
    matches!(decision, nexus_ipc::policyd::CapDecision::Allow)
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
    // RFC-0131: the wall clock starts unset and stays so until a holder of `time.set` sets it.
    let clock = Clock { wall: WallClock::new(), refused: 0, denied_line: false };

    nexus_abi::service_verdict_flush("timed");
    // The loop serves the routed (or declared fallback) pair; a disconnected or defective
    // endpoint ends the service with one line.
    let (recv_slot, send_slot) = server.slots();
    let mut state =
        State { server, registry, clock, sleepers: Sleepers::new(), awaiters: Awaiters::new() };
    ServiceLoop::new("timed", SlotPair::new(send_slot, recv_slot), on_request)
        .with_deadlines(
            nexus_service_topology::slots::timed::TIMER,
            // The wake a client asked for (already coalesced by its QoS window): timed's own
            // protocol deadline, run exactly when due.
            [
                DeadlineSource {
                    kind: DeadlineKind::Protocol,
                    slack_ns: 0,
                    next: |s: &State| s.sleepers.next_wake(),
                    run: wake_sleepers,
                },
                // The latest instant an `OP_AWAIT_WALLTIME` caller asked to be answered by.
                DeadlineSource {
                    kind: DeadlineKind::Protocol,
                    slack_ns: 0,
                    next: |s: &State| s.awaiters.next_deadline(),
                    run: expire_awaiters,
                },
            ],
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
    clock: Clock,
    /// `OP_SLEEP_UNTIL` callers held until their wake (bounded).
    sleepers: Sleepers<Waiter>,
    /// `OP_AWAIT_WALLTIME` callers held until the clock has an anchor or their deadline (bounded).
    awaiters: Awaiters<Waiter>,
}

/// The state reply under the await's op, with the clock as it is at `now_ns`.
fn rsp_await(wall: &WallClock, status: u8, nonce: u32, now_ns: u64) -> [u8; CLOCK_STATE_RSP_LEN] {
    let rsp = ClockStateRsp { status, ..crate::clock_state_rsp(nonce, &wall.state(now_ns)) };
    crate::encode_await_walltime_rsp(&rsp)
}

/// `OP_AWAIT_WALLTIME` (RFC-0131): answered at once when the clock is on the wanted source, the
/// deadline is past or the await is refused; otherwise the caller is held until a set leaves the
/// clock on that source or its deadline fires. Reads the clock, never changes it.
fn await_walltime(state: &mut State, frame: &[u8], responder: &mut Responder<'_>) {
    let now = nsec().ok();
    let decoded = crate::decode_await_walltime_req(frame);
    let nonce = decoded.map_or_else(|_| read_u32(frame, 4).unwrap_or(0), |req| req.nonce);
    let wall = &state.clock.wall;
    let verdict = match (decoded, now) {
        (Err(err), _) => Err(err.status()),
        (Ok(_), None) => Err(STATUS_INTERNAL),
        (Ok(req), Some(now)) => {
            let current = wall.state(now).source;
            match state.awaiters.verdict(current, req.want, req.deadline_mono_ns, now) {
                Verdict::AtOnce => Err(STATUS_OK),
                Verdict::Refuse(why) => Err(why.status()),
                Verdict::Hold => Ok(req),
            }
        }
    };
    let req = match verdict {
        Ok(req) => req,
        Err(status) => {
            let rsp = rsp_await(wall, status, nonce, now.unwrap_or(0));
            if !responder.reply(&rsp) {
                let _ = state.server.send(&rsp, Wait::Blocking);
            }
            return;
        }
    };
    let who = responder.take_cap().map_or(Waiter::CapLess, Waiter::Cap);
    if let Err(who) = state.awaiters.hold(req.deadline_mono_ns, req.want, nonce, who) {
        let rsp = rsp_await(wall, STATUS_OVER_LIMIT, nonce, now.unwrap_or(0));
        answer(&state.server, who, &rsp);
    }
}

/// The loop's deadline fired: every awaiter whose deadline has come is answered with the state
/// as it is now (unset, if no set anchored the clock in time).
fn expire_awaiters(state: &mut State, now_ns: u64) {
    let (server, wall) = (&state.server, &state.clock.wall);
    state.awaiters.take_due(now_ns, |nonce, who| {
        answer(server, who, &rsp_await(wall, STATUS_OK, nonce, now_ns));
    });
}

/// After a request: nobody stays held whose wanted source the clock is on. A set is a request,
/// so the set that leaves the clock on a source answers that source's awaiters in the same pass.
fn release_awaiters(state: &mut State) {
    if state.awaiters.is_empty() {
        return;
    }
    let now_ns = nsec().unwrap_or(0);
    let (server, wall) = (&state.server, &state.clock.wall);
    state.awaiters.take_satisfied(wall.state(now_ns).source, |nonce, who| {
        answer(server, who, &rsp_await(wall, STATUS_OK, nonce, now_ns));
    });
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    if header_ok(request.frame) && request.frame[3] == OP_SLEEP_UNTIL {
        sleep_until(state, request.frame, responder);
        return;
    }
    if header_ok(request.frame) && request.frame[3] == OP_AWAIT_WALLTIME {
        await_walltime(state, request.frame, responder);
        return;
    }
    let rsp = handle_frame(
        &mut state.registry,
        &mut state.clock,
        request.sender_service_id,
        request.frame,
    );
    if !responder.reply(&rsp) {
        let _ = state.server.send(&rsp, Wait::Blocking);
    }
    release_awaiters(state);
}

fn handle_frame(
    registry: &mut TimerRegistry,
    clock: &mut Clock,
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
        OP_GET_WALLTIME => handle_walltime(&clock.wall, frame),
        OP_SET_WALLTIME => handle_set_walltime(clock, sender_service_id, frame),
        OP_CLOCK_STATE => handle_clock_state(&clock.wall, frame),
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
///
/// Answers from the clock's state alone; `STATUS_UNAVAILABLE` while it is unset (RFC-0131).
fn handle_walltime(wall: &WallClock, frame: &[u8]) -> Vec<u8> {
    let nonce = read_u32(frame, 4).unwrap_or(0);
    if frame.len() != WALLTIME_REQ_LEN {
        return rsp_walltime(STATUS_MALFORMED, nonce, 0);
    }
    match nsec().ok().and_then(|now| wall.now(now)) {
        Some(epoch_ns) => rsp_walltime(STATUS_OK, nonce, epoch_ns),
        None => rsp_walltime(STATUS_UNAVAILABLE, nonce, 0),
    }
}

/// `OP_SET_WALLTIME` (RFC-0131): the frame is decoded bounded, policyd is asked whether the
/// kernel's sender id holds `time.set`, and only an allow reaches the clock. The monotonic side
/// (registry, sleepers) is not in reach here.
fn handle_set_walltime(clock: &mut Clock, sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    let nonce = read_u32(frame, 4).unwrap_or(0);
    let refuse = |status| {
        let rsp = SetWalltimeRsp { status, nonce, applied: APPLIED_NONE, offset_ns: 0 };
        crate::encode_set_walltime_rsp(&rsp).to_vec()
    };
    let req = match crate::decode_set_walltime_req(frame) {
        Ok(req) => req,
        Err(err) => return refuse(err.status()),
    };
    let allowed = may_set_time(sender_service_id);
    let Ok(now) = nsec() else {
        return refuse(if allowed { STATUS_INTERNAL } else { STATUS_DENIED });
    };
    let network_before = clock.wall.state(now).network_confirmed;
    let outcome =
        clock.wall.admit(allowed, req.source, req.epoch_ns, req.mono_ns, req.uncertainty_ns, now);
    match outcome {
        Ok(applied) => {
            if applied.kind == AppliedKind::Anchored {
                emit_line("timed: walltime anchored");
            }
            if req.source == Source::Network && !network_before {
                emit_line("timed: walltime refined (source=sntp)");
            }
        }
        Err(SetError::Denied) => {
            if !core::mem::replace(&mut clock.denied_line, true) {
                emit_line("timed: set denied");
            }
        }
        Err(SetError::Refused(why)) => {
            if clock.refused < MAX_REFUSED_LINES {
                emit_line(&alloc::format!("timed: set refused (reason={})", why.reason()));
            }
            clock.refused = clock.refused.saturating_add(1);
        }
    }
    crate::encode_set_walltime_rsp(&crate::set_walltime_rsp(req.nonce, outcome)).to_vec()
}

/// `OP_CLOCK_STATE` (RFC-0131): read-only, any caller with a timed route.
fn handle_clock_state(wall: &WallClock, frame: &[u8]) -> Vec<u8> {
    let nonce = match crate::decode_clock_state_req(frame) {
        Ok(nonce) => nonce,
        Err(err) => {
            return rsp_status(OP_CLOCK_STATE, err.status(), read_u32(frame, 4).unwrap_or(0))
        }
    };
    let Ok(now) = nsec() else {
        return rsp_status(OP_CLOCK_STATE, STATUS_INTERNAL, nonce);
    };
    crate::encode_clock_state_rsp(&crate::clock_state_rsp(nonce, &wall.state(now))).to_vec()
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
