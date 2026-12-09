// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: OS-lite backend for abilitymgr — the broker service loop and the live registry
//! probe. The grants a launch records come from the one permission authority, policyd
//! (`grants.rs`, RFC-0111 §6): no manifest and no build-time table is read here.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: No tests (OS service loop; broker/wire/seen logic host-tested in their modules)
//!
//! OS-lite backend for abilitymgr — the ability-lifecycle broker service loop.
//!
//! Routes its endpoint, receives request frames, drives the pure [`Broker`] via
//! [`wire::dispatch`], and emits deterministic `abilitymgr: …` markers. The lifecycle
//! clock and the orders to execd (TASK-0333 6d) live in `orders.rs`.

use nexus_ipc::service_loop::{DeadlineKind, DeadlineSource, Request, Responder, ServiceLoop};
use nexus_ipc::{Client as _, KernelClient, KernelServer, Server as _, Wait};
use nexus_service_topology::slots::abilitymgr as topo;

use crate::lifecycle::{AbilityState, Broker};
use crate::wire::{dispatch, Event};

mod grants;
mod orders;

use nexus_abi::DebugLine;

/// Result type for abilitymgr OS operations.
pub type AbilitymgrResult<T> = Result<T, AbilitymgrError>;

/// Errors from the abilitymgr service.
#[derive(Debug)]
pub enum AbilitymgrError {
    /// IPC error.
    Ipc(&'static str),
}

impl core::fmt::Display for AbilitymgrError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ipc(msg) => write!(f, "ipc: {}", msg),
        }
    }
}

/// Notifies init once the service reports readiness.
pub struct ReadyNotifier(alloc::boxed::Box<dyn FnOnce() + Send>);

impl ReadyNotifier {
    /// Creates a notifier from the provided closure.
    pub fn new<F>(func: F) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self(alloc::boxed::Box::new(func))
    }

    /// Signals readiness to the caller.
    pub fn notify(self) {
        (self.0)();
    }
}

/// Main service loop for abilitymgr.
pub fn service_main_loop(notifier: ReadyNotifier) -> AbilitymgrResult<()> {
    notifier.notify();
    let _ = nexus_service_entry::ready("abilitymgr: ready");

    // RFC-0065: prove the live resolve hop — ask the registry (bundlemgrd) for the
    // installed app list. Best-effort: any failure just logs and is non-fatal.
    probe_registry();

    let server = route_abilitymgr_blocking().ok_or(AbilitymgrError::Ipc("route failed"))?;

    let broker = Broker::new();
    let grants = grants::PolicydGrants::new();

    nexus_abi::service_verdict_flush("abilitymgr");
    let mut state = State {
        server,
        broker,
        grants,
        lifecycle: orders::Lifecycle::new(),
        // The reaper of record's kernel identity: the one sender whose death reports count.
        execd_sid: nexus_abi::service_id_from_name(b"execd"),
    };
    // TASK-0333 6e-2 (ADR-0086): memd hears the bands before the first request is taken.
    state.lifecycle.publish_bands(&state.broker);
    // TASK-0333 6d: the freeze clock — the loop's ONE waitset over the server endpoint and its
    // one-shot timer, armed at the first hidden app's grace. In this form an answer goes out
    // at once (never merged into the next receive, P5c): a frozen app's grace never waits for
    // the next request.
    ServiceLoop::new("abilitymgr", topo::SERVER, on_request)
        .with_deadlines(
            topo::TIMER,
            [DeadlineSource {
                kind: DeadlineKind::Lifecycle,
                slack_ns: 0,
                next: |s: &State| s.broker.next_freeze_deadline(),
                run: on_freeze_due,
            }],
        )
        .run(&mut state)
}

/// What the loop's handlers work on.
struct State {
    /// The cap-less answer (the bring-up form): sent on the server's SEND half.
    server: KernelServer,
    /// The broker owns lifecycle state for the life of the service.
    broker: Broker,
    /// RFC-0111 §6: the permission authority, asked per launch over the declared policyd leg.
    grants: grants::PolicydGrants,
    lifecycle: orders::Lifecycle,
    execd_sid: u64,
}

impl State {
    /// Answers on the moved reply cap, else on the server's SEND half.
    fn answer(&self, responder: &mut Responder<'_>, rsp: &[u8]) {
        if !responder.reply(rsp) {
            let _ = self.server.send(rsp, Wait::Blocking);
        }
    }
}

/// A grace ran out: every instance hidden past it is frozen; memd hears the new bands.
fn on_freeze_due(state: &mut State, now: u64) {
    state.lifecycle.pump(&mut state.broker, now);
    state.lifecycle.publish_bands(&state.broker);
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    serve(state, request, responder);
    // TASK-0333 6e-2 (ADR-0086): whatever this request changed, memd hears before the next
    // request is taken — the bands are a diff, so a quiet pass costs nothing.
    state.lifecycle.publish_bands(&state.broker);
}

fn serve(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let frame = request.frame;
    let sender_service_id = request.sender_service_id;
    if frame.get(3) == Some(&crate::protocol::OP_SEEN) {
        // The compositor's sighting (one-way, never answered): the policy decides, the order
        // goes to execd — the lifecycle contract of ADR-0083.
        state.lifecycle.on_seen(&mut state.broker, frame, sender_service_id);
        return;
    }
    if crate::seen::is_compositor_up(frame) {
        // A new compositor runs (RFC-0112, one-way): the frozen run again.
        state.lifecycle.on_compositor_up(&mut state.broker, sender_service_id);
        return;
    }
    if frame.get(3) == Some(&crate::protocol::OP_MEM_SQUEEZE) {
        // The memory authority's squeeze order (ADR-0087): a suspended instance alone, carried
        // to the parent, the parent's totals answered.
        let rsp = state.lifecycle.on_mem_squeeze(&state.broker, frame, sender_service_id);
        state.answer(responder, &rsp);
        return;
    }
    if frame.get(3) == Some(&crate::protocol::OP_MEM_KILL) {
        // The memory authority's order (ADR-0086): judged against the lifecycle truth (never
        // the foreground), carried to the parent, answered.
        let rsp = state.lifecycle.on_mem_kill(&mut state.broker, frame, sender_service_id);
        state.answer(responder, &rsp);
        return;
    }
    // TASK-0065B session gate: OP_LAUNCH is refused until sessiond reports an ACTIVE session.
    // Fail-closed (sessiond unreachable = deny): windowd's greeter gate is UX, THIS is the
    // authority-side enforcement (host-tested in `handoff`).
    let out = if is_launch_request(frame)
        && !launch_target_is_pre_session(frame)
        && !session_gate_active()
    {
        emit_line("abilitymgr: launch denied (session)");
        crate::wire::Dispatched { response: launch_denied_response(), event: None }
    } else if !crate::wire::exited_frame_allowed(frame, sender_service_id, state.execd_sid) {
        // TASK-0333 6a: a death is the reaper's to report — the kernel sender id decides,
        // never the frame (a forged death would free a live instance).
        emit_line("abilitymgr: exited denied (sender)");
        crate::wire::Dispatched {
            response: crate::wire::denied_response(crate::protocol::OP_INSTANCE_EXITED),
            event: None,
        }
    } else {
        dispatch(&mut state.broker, frame, &mut state.grants)
    };
    if let Some(event) = out.event {
        settle_event(&mut state.broker, &event);
    }
    // RFC-0112 (TASK-0348 P15): a kept one-instance role died before the compositor saw it —
    // the asker expects it to run, so it is launched anew here (the launch path, with its
    // grants and its spawn), named.
    if let Some(app) = state.broker.take_relaunch() {
        DebugLine::new().put(b"abilitymgr: relaunch (app=").str(&app).put(b")").emit();
        let anew = dispatch(
            &mut state.broker,
            &crate::wire::encode_launch(&app, "main"),
            &mut state.grants,
        );
        if let Some(event) = anew.event {
            settle_event(&mut state.broker, &event);
        }
    }
    // A one-way event (`OP_INSTANCE_EXITED`) has no answer.
    if out.response.is_empty() {
        return;
    }
    state.answer(responder, &out.response);
}

/// Best-effort: query the registry (`bundlemgrd` `OP_LIST_APPS`) for the installed
/// app list and report the count — the live half of the launch resolve path.
///
/// Uses the production CAP_MOVE request/reply over the init-provisioned
/// `abilitymgr→bundlemgrd` route (RFC-0066 P3): route to bundlemgrd's request
/// endpoint + our `@reply` inbox, move a reply cap so bundlemgrd answers us, then
/// receive the response. Bounded + non-fatal — any failure emits a skip marker and
/// the service continues.
fn probe_registry() {
    // The declared legs (TASK-0324 P7-d): bundlemgrd's request endpoint and our reply inbox.
    let send_slot = topo::BUNDLEMGRD.send;

    let mut req = [0u8; 4];
    nexus_abi::bundlemgrd::encode_list_apps(&mut req);

    // Move a clone of our reply-send cap into the request so bundlemgrd replies to
    // our @reply inbox (CAP_MOVE).
    //
    // ONE exchange (TASK-0054C P2-d): a waited send (queue space or bundlemgrd's death), then
    // the frame bundlemgrd's decoder recognises — this inbox is shared with the sessiond leg
    // below. The `cap_close` that used to run here after a SUCCESSFUL send closed a slot
    // CAP_MOVE had already handed away: a slot-reuse hazard, and the same bug sat in the
    // sessiond gate.
    let mut buf = [0u8; 256];
    match nexus_ipc::exchange::call_matching(send_slot, topo::REPLY, &req, &mut buf, |rsp| {
        nexus_abi::bundlemgrd::decode_list_apps_header(rsp)
    }) {
        Ok((status, count)) if status == nexus_abi::bundlemgrd::STATUS_OK => {
            DebugLine::new().put(b"abilitymgr: registry ok (n=").u64(count as u64).put(b")").emit();
        }
        Ok(_) => emit_line("abilitymgr: registry recv err"),
        Err(_) => emit_line("abilitymgr: registry send fail"),
    }
}

/// True for a v1 OP_LAUNCH request frame (the only session-gated op).
fn is_launch_request(frame: &[u8]) -> bool {
    frame.len() >= 4
        && frame[0] == crate::protocol::MAGIC0
        && frame[1] == crate::protocol::MAGIC1
        && frame[2] == crate::protocol::VERSION
        && frame[3] == crate::protocol::OP_LAUNCH
}

/// True when the OP_LAUNCH target is a PRE-SESSION role (bundle_type=greeter,
/// build-generated `APP_PRE_SESSION`): the login surface must launch BEFORE a
/// session exists — that is its entire purpose. Declarative via bundle_type;
/// every other launch stays session-gated (fail-closed).
fn launch_target_is_pre_session(frame: &[u8]) -> bool {
    // `[A,M,ver,OP_LAUNCH, app_len:u8, app...]`
    let Some(&app_len) = frame.get(4) else { return false };
    let Some(app) = frame.get(5..5 + app_len as usize) else { return false };
    let Ok(app) = core::str::from_utf8(app) else { return false };
    crate::caps::APP_PRE_SESSION.contains(&app)
}

/// The gate's denial reply: `[A, M, ver, OP_LAUNCH|RESPONSE, STATUS_DENIED]`.
fn launch_denied_response() -> alloc::vec::Vec<u8> {
    alloc::vec![
        crate::protocol::MAGIC0,
        crate::protocol::MAGIC1,
        crate::protocol::VERSION,
        crate::protocol::OP_LAUNCH | crate::protocol::OP_RESPONSE,
        crate::protocol::STATUS_DENIED,
    ]
}

/// Live session gate (TASK-0065B): one bounded GET_STATE query to sessiond per
/// launch request (launches are user-paced — no caching needed in v0).
/// Fail-closed: any routing/transport/decode failure counts as "no session".
fn session_gate_active() -> bool {
    // The declared legs (TASK-0324 P7-d): sessiond's request endpoint and our reply inbox.
    let send_slot = topo::SESSIOND.send;

    let mut req = [0u8; 4];
    nexus_abi::sessiond::encode_get_state(&mut req);
    // The sessiond answer on the same shared inbox (TASK-0054C P2-d); the stale `// 500ms
    // bound` comment and the send-retry loop went with the exchange.
    let mut buf = [0u8; 512];
    nexus_ipc::exchange::call_matching(send_slot, topo::REPLY, &req, &mut buf, |rsp| {
        nexus_abi::sessiond::decode_get_state_header(rsp)
    })
    .is_ok_and(|(status, state, _idx, _count)| {
        status == nexus_abi::sessiond::STATUS_OK && state == nexus_abi::sessiond::STATE_ACTIVE
    })
}

/// execd image id of the shared app-host runtime (execd os_lite
/// `IMG_APPHOST`) — the ONE process image every ui-program app runs in; the
/// per-app payload arrives via bundlemgrd GET_PAYLOAD (child VMO slot 7).
const IMG_APPHOST: u8 = 4;

/// app-id → execd image id, manifest-driven: any bundle declaring
/// `payload_kind = "ui-program"` (build-time `APP_UI_PROGRAMS` table from
/// `bundles/<app>/manifest.toml`) spawns the app-host runtime.
fn image_for_app(app_id: &str) -> Option<u8> {
    crate::caps::APP_UI_PROGRAMS.iter().any(|id| *id == app_id).then_some(IMG_APPHOST)
}

/// Requests the process spawn from execd (`OP_EXEC_IMAGE` frame, requester
/// = "abilitymgr"; policyd verifies identity + `proc.spawn`). Bounded reply
/// wait; every failure path is a marker.
fn spawn_app(app_id: &str) -> Option<u32> {
    let Some(image_id) = image_for_app(app_id) else {
        // Registry apps without a spawnable payload (chat/search placeholder
        // ELFs) launch their windowd-hosted windows instead — by value.
        emit_line("abilitymgr: launch spawn skipped (no payload image)");
        return None;
    };
    // The declared execd leg (TASK-0324 P7-d): pinned before this task runs.
    let (send_slot, recv_slot) = (topo::EXECD.send, topo::EXECD.recv);
    // Request v1 (+append-only app-id extension, TASK-0080D GET_PAYLOAD):
    // [E, X, ver, op=1, image_id, stack_pages, requester_len, requester...,
    //  app_len:u8, app...] — execd resolves the payload for the app id.
    const REQUESTER: &[u8] = b"abilitymgr";
    let app = app_id.as_bytes();
    if app.is_empty() || app.len() > 48 {
        emit_line("abilitymgr: FAIL launch spawn (app id length)");
        return None;
    }
    let mut req = [0u8; 128];
    req[0] = b'E';
    req[1] = b'X';
    req[2] = 1;
    req[3] = 1; // OP_EXEC_IMAGE
    req[4] = image_id;
    // Stack pages: execd reserves an app-host's stack itself (`images::stack_pages`:
    // 8 MiB, lazy — the page an app renders decides its depth, the memory authority
    // its RAM); the byte names a probe image's stack and is the floor here.
    req[5] = 16;
    req[6] = REQUESTER.len() as u8;
    req[7..7 + REQUESTER.len()].copy_from_slice(REQUESTER);
    let mut len = 7 + REQUESTER.len();
    req[len] = app.len() as u8;
    req[len + 1..len + 1 + app.len()].copy_from_slice(app);
    len += 1 + app.len();
    let Ok(client) = KernelClient::new_with_slots(send_slot, recv_slot) else {
        emit_line("abilitymgr: FAIL launch spawn (client)");
        return None;
    };
    if client.send(&req[..len], Wait::Blocking).is_err() {
        emit_line("abilitymgr: FAIL launch spawn (send)");
        return None;
    }
    // WAIT for the reply `[E,X,ver,op|0x80,status,pid:u32le]` — no clock (TASK-0324 P7-b):
    // execd answers on its response endpoint or dies (which closes it and ends the wait).
    let mut rsp = [0u8; 16];
    loop {
        match client.recv_into(Wait::Blocking, &mut rsp) {
            Ok(n) if n >= 9 && rsp[3] == 0x81 => {
                if rsp[4] == 0 {
                    let pid = u32::from_le_bytes([rsp[5], rsp[6], rsp[7], rsp[8]]);
                    emit_inst_line(b"abilitymgr: spawn ok (pid=", pid);
                    return Some(pid);
                }
                emit_line("abilitymgr: FAIL launch spawn (execd status)");
                return None;
            }
            Ok(_) => {} // unrelated frame on the shared channel — keep waiting
            Err(_) => {
                emit_line("abilitymgr: FAIL launch spawn (execd channel closed)");
                return None;
            }
        }
    }
}

/// abilitymgr's own server pair: the DECLARED slots init pins before this task runs
/// (TASK-0324 P4f-1a / P7-d) — no route ask.
fn route_abilitymgr_blocking() -> Option<KernelServer> {
    KernelServer::new_with_slots(topo::SERVER.recv, topo::SERVER.send).ok()
}

/// A dispatched event: its marker, and for a launch the spawn hop (RFC-0065 launch chain,
/// TASK-0080D) — the broker approved the launch, abilitymgr (the ONLY spawner of apps, policy
/// `proc.spawn`) asks execd for the process; failures are markers, never silent. The pid execd
/// answers binds the instance to the process whose death the reaper will report (TASK-0333 6a).
fn settle_event(broker: &mut Broker, event: &Event) {
    emit_event(event);
    if let Event::Launched { app_id, instance_id } = event {
        if let Some(pid) = spawn_app(app_id) {
            let _ = broker.bind_pid(*instance_id, pid);
        }
    }
}

/// Emits the deterministic UART marker for a lifecycle event.
fn emit_event(event: &Event) {
    match event {
        Event::Launched { app_id, instance_id } => {
            // `abilitymgr: launch (app=<app>, inst=<id>)`
            DebugLine::new()
                .put(b"abilitymgr: launch (app=")
                .str(app_id)
                .put(b", inst=")
                .u64(u64::from(*instance_id))
                .put(b")")
                .emit();
        }
        // RFC-0112: a one-instance role asked again — the running instance answered.
        Event::LaunchKept { app_id, instance_id } => {
            DebugLine::new()
                .put(b"abilitymgr: launch kept (app=")
                .str(app_id)
                .put(b", inst=")
                .u64(u64::from(*instance_id))
                .put(b")")
                .emit();
        }
        // RFC-0111 §6: the authority holds nothing for the app — never published, rejected at
        // publish (`policyd: app grants reject`), or unreachable (`abilitymgr: FAIL grants ask`).
        Event::LaunchDenied { app_id } => {
            DebugLine::new()
                .put(b"abilitymgr: launch denied (grants app=")
                .str(app_id)
                .put(b")")
                .emit();
        }
        // TASK-0352 P1/P3 (ADR-0093): the app has its limit of instances — the refusal names the
        // app, its instances and its limit; the other apps keep running (the lane counts this).
        Event::LaunchRefused { app_id, instances, limit } => {
            DebugLine::new()
                .put(b"abilitymgr: launch refused (app=")
                .str(app_id)
                .put(b", instances=")
                .u64(*instances as u64)
                .put(b" limit=")
                .u64(*limit as u64)
                .put(b")")
                .emit();
        }
        Event::Transitioned { instance_id, to } => match to {
            AbilityState::Foreground => emit_inst_line(b"abilitymgr: fg (inst=", *instance_id),
            AbilityState::Background => emit_inst_line(b"abilitymgr: bg (inst=", *instance_id),
            AbilityState::Suspended => emit_inst_line(b"abilitymgr: suspend (inst=", *instance_id),
            AbilityState::Stopped => emit_inst_line(b"abilitymgr: stop (inst=", *instance_id),
            AbilityState::Started => emit_inst_line(b"abilitymgr: start (inst=", *instance_id),
            AbilityState::Created => {}
        },
        // TASK-0333 6a: `abilitymgr: stop (inst=<id> app=<app> pid=<pid> code=<code> live=<n>)`
        // — the reaper reported the death; the instance is gone, `live` instances remain.
        Event::Exited { instance_id, app_id, pid, code, live } => {
            DebugLine::new()
                .put(b"abilitymgr: stop (inst=")
                .u64(u64::from(*instance_id))
                .put(b" app=")
                .str(app_id)
                .put(b" pid=")
                .u64(u64::from(*pid))
                .put(b" code=")
                .i64(i64::from(*code))
                .put(b" live=")
                .u64(*live as u64)
                .put(b")")
                .emit();
        }
        Event::ExitedUnknown { pid } => emit_inst_line(b"abilitymgr: exited unknown (pid=", *pid),
    }
}

fn emit_inst_line(prefix: &[u8], id: u32) {
    DebugLine::new().put(prefix).u64(u64::from(id)).put(b")").emit();
}

fn emit_line(message: &str) {
    if nexus_abi::service_line(message.as_bytes()) {
        return;
    }
    DebugLine::new().str(message).emit();
}
