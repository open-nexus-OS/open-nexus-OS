// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: sessiond OS-lite runtime — owns the `session-start` boot stage and
//! serves the session wire protocol (`nexus_wire::sessiond` version 2, RFC-0138).
//! OWNERS: @runtime
//! STATUS: Functional (greeter/active state + manifest user registry; a login is the
//! vault's `LOGIN_CHECK`; `Locked` reserved)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: state/users/serve host tests; QEMU marker ladder.
//! INVARIANTS:
//! - `sessiond: ready` emits once, before the session decision
//! - session markers are REAL state transitions, never decoration:
//!   `sessiond: greeter (n=…)` = greeter owns the display;
//!   `sessiond: session start (user=… product=…[ auto])` = the one
//!   `SessionState::login()` transition (auto-login runs the SAME transition)
//! - the request loop is fully reactive (blocking recv, no polling)
//! - clients only ever READ state or request login — state is never forged
//! - the one outbound call is `LOGIN_CHECK` to keystored, blocking: keystored never waits on
//!   sessiond (its watch is sent unanswered), so the two cannot wait on each other

#![cfg(all(nexus_env = "os", feature = "os-lite"))]

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::fmt::Write as _;

use nexus_ipc::service_loop::{Request, Responder, ServiceLoop};
use nexus_ipc::{KernelServer, Server as _, Wait};
use nexus_service_topology::slots::sessiond as slots;
use nexus_wire::sessiond as wire;
use nexus_wire::vault;
use nexus_wire::vault::user::{self, Grant, LoginCheck};

use crate::serve::{self, Served, Vault};
use crate::state::SessionState;
use crate::users::{shipped_registry, UserRegistry};

/// Result alias used by the lite sessiond backend.
pub type SessiondResult<T> = Result<T, SessiondError>;

/// Ready notifier invoked once the service becomes available.
pub struct ReadyNotifier(Box<dyn FnOnce() + Send>);

impl ReadyNotifier {
    /// Creates a notifier from the provided closure.
    pub fn new<F>(func: F) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self(Box::new(func))
    }

    /// Signals readiness to the caller.
    pub fn notify(self) {
        (self.0)();
    }
}

/// Errors surfaced by the lite sessiond backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessiondError {
    /// IPC transport failure.
    Ipc(&'static str),
    /// The embedded user manifest failed validation (host tests make this
    /// unreachable for shipped builds; loud, never silent).
    Manifest,
}

impl fmt::Display for SessiondError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ipc(what) => write!(f, "sessiond ipc: {what}"),
            Self::Manifest => write!(f, "sessiond: users manifest invalid"),
        }
    }
}

/// Kernel-IPC backed sessiond loop: loads the user registry, runs the session
/// decision (auto-login manifest knob or greeter), then serves
/// GET_STATE/LOGIN. The resolved user's `product` selects the SystemUI shell
/// profile in windowd.
pub fn service_main_loop(notifier: ReadyNotifier) -> SessiondResult<()> {
    let server = bind_server()?;
    let registry = match shipped_registry() {
        Ok(registry) => registry,
        Err(_) => {
            let _ = nexus_abi::debug_println("sessiond: users manifest invalid");
            nexus_abi::service_verdict_flush("sessiond");
            return Err(SessiondError::Manifest);
        }
    };
    let mut state = SessionState::Greeter;
    notifier.notify();
    let _ = nexus_service_entry::ready("sessiond: ready");
    // The session decision — REAL state, not decoration. Auto-login (manifest
    // knob, proof lanes / bring-up) runs the SAME login() transition the
    // greeter click does and asks nobody (RFC-0138: a build's decision);
    // without it the greeter owns the display.
    match registry.auto_login {
        Some(idx) if state.login(idx).is_ok() => {
            emit_session_start(&registry, idx, true);
        }
        _ => {
            let mut line = String::new();
            let _ = write!(line, "sessiond: greeter (n={})", registry.users.len());
            let _ = nexus_abi::debug_println(&line);
        }
    }
    nexus_abi::service_verdict_flush("sessiond");
    let mut service = Service {
        server,
        registry,
        state,
        rsp: [0u8; serve::RSP_LEN],
        // TASK-0324 P7-c: session state is PUSHED. A subscriber (windowd) moves the SEND cap
        // of its push channel with `OP_WATCH`; we keep it, acknowledge, push the current
        // snapshot at once and again on every transition. A push that fails (peer gone)
        // drops the watcher.
        watchers: Vec::new(),
    };
    ServiceLoop::new("sessiond", slots::SERVER, on_request).run(&mut service)
}

/// What the loop's request handler works on.
struct Service {
    /// The cap-less answer (the bring-up form): sent on the server's SEND half.
    server: KernelServer,
    registry: UserRegistry,
    state: SessionState,
    rsp: [u8; serve::RSP_LEN],
    watchers: Vec<u32>,
}

/// The vault behind `slots::KEYSTORED`. The answer comes on the reply inbox whose one SEND
/// clone travels with the request: only the asked service holds it.
struct OsVault;

impl Vault for OsVault {
    fn login_check(&mut self, user: &[u8], grant: &Grant, prover: u64) -> Option<u8> {
        let mut req = [0u8; user::LOGIN_CHECK_MAX_LEN];
        let check = LoginCheck { user, grant: *grant, prover };
        let status = user::encode_login_check(&check, &mut req).and_then(|len| {
            let mut buf = [0u8; 16];
            nexus_ipc::exchange::call_matching(
                slots::KEYSTORED.send,
                slots::REPLY,
                &req[..len],
                &mut buf,
                |frame| vault::decode_rsp(vault::OP_LOGIN_CHECK, frame).map(|(status, _)| status),
            )
            .ok()
        });
        // The frame carried the grant.
        req.fill(0);
        core::hint::black_box(&req);
        status
    }
}

fn on_request(service: &mut Service, request: &Request<'_>, responder: &mut Responder<'_>) {
    let Service { server, registry, state, rsp, watchers } = service;
    let frame = request.frame;
    if wire::decode_request_op(frame) == Some(wire::OP_WATCH) {
        let Some(reply) = responder.take_cap() else {
            // A watch without a moved push cap has nothing to be pushed to.
            let _ = nexus_abi::debug_println("sessiond: watch without push cap");
            return;
        };
        let push_slot = reply.slot();
        core::mem::forget(reply);
        let ack =
            [wire::MAGIC0, wire::MAGIC1, wire::VERSION, wire::OP_WATCH | 0x80, wire::STATUS_OK];
        let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, ack.len() as u32);
        let _ = nexus_abi::ipc_send_v1(push_slot, &hdr, &ack, nexus_abi::IPC_SYS_NONBLOCK, 0);
        let len = serve::encode_state_rsp(registry, state, rsp);
        // Every watcher hears the snapshot a new one gets: a dead one — the compositor a
        // restarted one replaces (RFC-0112) — is dropped here, not at the next transition.
        watchers.retain(|slot| push_frame(*slot, &rsp[..len]));
        if push_frame(push_slot, &rsp[..len]) {
            watchers.push(push_slot);
        }
        return;
    }
    let was_active = state.active_user();
    let (len, served) =
        serve::handle_request(frame, request.sender_service_id, registry, state, &mut OsVault, rsp);
    match served {
        Served::Quiet => {}
        Served::Started(idx) => emit_session_start(registry, idx, false),
        Served::Refused(why) => {
            let mut line = String::new();
            let _ = write!(line, "sessiond: login refused (why={})", why.why());
            let _ = nexus_abi::debug_println(&line);
        }
    }
    let out = &rsp[..len];
    if !responder.reply(out) {
        let _ = server.send(out, Wait::Blocking);
    }
    if state.active_user() != was_active {
        let len = serve::encode_state_rsp(registry, state, rsp);
        watchers.retain(|slot| push_frame(*slot, &rsp[..len]));
    }
}

/// One push to a watcher's channel. False (and the cap closed) when the peer is gone or its
/// queue is full — a watcher that cannot take a push is dropped, never retried on a clock.
fn push_frame(slot: u32, frame: &[u8]) -> bool {
    let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, frame.len() as u32);
    if nexus_abi::ipc_send_v1(slot, &hdr, frame, nexus_abi::IPC_SYS_NONBLOCK, 0).is_ok() {
        return true;
    }
    let _ = nexus_abi::cap_close(slot);
    false
}

/// The one session-start marker: fires only on a real login() transition.
fn emit_session_start(registry: &UserRegistry, idx: usize, auto: bool) {
    let user = &registry.users[idx];
    let mut line = String::new();
    let _ = write!(
        line,
        "sessiond: session start (user={} product={}{})",
        user.id,
        user.product,
        if auto { " auto" } else { "" }
    );
    let _ = nexus_abi::debug_println(&line);
}

/// Bind the server endpoint: the declared slots init's arm pinned before resume (no route
/// ask — asks have no clock since TASK-0324 P7-b, and a start-up ask can deadlock init).
fn bind_server() -> SessiondResult<KernelServer> {
    KernelServer::new_with_slots(slots::SERVER.recv, slots::SERVER.send)
        .map_err(|_| SessiondError::Ipc("bind"))
}
