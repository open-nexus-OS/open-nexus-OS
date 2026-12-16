// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: rngd on the OS — the single entropy authority (ADR-0108). One `ServiceLoop`: the
//! request endpoint and ONE `Device` deadline on rngd's one-shot (`slots::rngd::TIMER`). The
//! deadline first binds the source (init grants the window and pins the tree before rngd runs:
//! no owner waits for its grant), then steps the pipeline — one source step per firing, each step's delay re-arms — until the
//! generator is seeded, afterwards only to gather a reseed block. Requests are answered from
//! the generator and never wait on the device. `rngd: ready` is announced when the startup test
//! passed AND the generator is seeded; a latched failure is named once and every request
//! after it is `STATUS_UNAVAILABLE`.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Stable wire (v1)
//! TEST_COVERAGE: the pipeline and the wire are host-tested (tests/pipeline.rs); the loop by the
//!   QEMU ladder (`rngd: ready`, `rngd: mmio window mapped ok`, `SELFTEST: rng entropy ok`)
//!
//! SECURITY INVARIANTS:
//! - Entropy, key and seed bytes are NEVER logged; every line is a fixed string
//! - All requests are policy-gated via sender_service_id
//! - Requests are bounded to MAX_ENTROPY_BYTES

mod bind;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use nexus_ipc::route;
use nexus_ipc::route::{NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::service_loop::{DeadlineKind, DeadlineSource, Request, Responder, ServiceLoop};
use nexus_ipc::{KernelServer, Server as _, Wait};
use nexus_service_topology::SlotPair;

use crate::health::Test;
use crate::pipeline::{Event, Next, Pipeline};
use crate::protocol::*;
use crate::secret::wipe;
use crate::serve::{self, Frame};
use crate::source::SourceFailure;

use bind::{BindStop, Kind, OsSource};

/// Flag to emit MMIO proof marker only once (proves designated owner service mapped its window).
static MMIO_PROOF_EMITTED: AtomicBool = AtomicBool::new(false);

/// The kernel's swap key is seeded (this boot).
static SWAP_KEY_SEEDED: AtomicBool = AtomicBool::new(false);

/// Result type for rngd operations.
pub type RngdResult<T> = Result<T, RngdError>;

/// Errors from the rngd service.
#[derive(Debug)]
pub enum RngdError {
    /// IPC error.
    Ipc(&'static str),
    /// Device not available.
    DeviceUnavailable,
}

impl core::fmt::Display for RngdError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ipc(msg) => write!(f, "ipc: {}", msg),
            Self::DeviceUnavailable => write!(f, "rng device unavailable"),
        }
    }
}

/// Notifies init once the service reports readiness.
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

/// Where rngd's source is.
enum Phase {
    /// Before the first firing: the window and the tree are in place (init grants them first).
    Binding { tree: Option<&'static [u8]> },
    /// The pipeline over the bound source.
    Running { pipeline: Pipeline<OsSource>, kind: Kind },
    /// No source (named once): every request is `STATUS_UNAVAILABLE`.
    Stopped,
}

/// What the loop's handlers work on (one thread: the request handler and the deadline run in
/// sequence, never at once).
struct State {
    /// The cap-less answer (the bring-up form): sent on the server's SEND half.
    server: KernelServer,
    phase: Phase,
    /// The Device deadline's next firing (absolute nsec), `None` = nothing wanted.
    deadline: Option<u64>,
    /// Signalled with `rngd: ready` (seeded), once.
    notifier: Option<ReadyNotifier>,
}

impl State {
    fn pipeline(&mut self) -> Option<&mut Pipeline<OsSource>> {
        match &mut self.phase {
            Phase::Running { pipeline, .. } => Some(pipeline),
            _ => None,
        }
    }
}

/// Main service loop for rngd.
///
/// # Security
/// - All entropy requests are policy-gated via `policyd` OP_CHECK_CAP.
/// - Entropy bytes are NEVER logged.
/// - Bounded requests only (max 256 bytes).
pub fn service_main_loop(notifier: ReadyNotifier) -> RngdResult<()> {
    // Route to get our IPC endpoint.
    let server = route_rngd_blocking().ok_or(RngdError::Ipc("route failed"))?;

    // RFC-0068: emit rngd's folded bring-up markers as one `rngd N/N` grid line before the loop,
    // so the service is visible as a group (expand with `NEXUS_LOG_EXPAND=rngd`); proof prints raw.
    nexus_abi::service_verdict_flush("rngd");
    // The loop serves the routed (or declared fallback) pair; transient errors continue, a
    // disconnected or defective endpoint ends the service with one line. `rngd: ready` waits
    // for the seed (ADR-0108 §6): the Device deadline binds and steps the source from now on.
    let (recv_slot, send_slot) = server.slots();
    let mut state = State {
        server,
        phase: Phase::Binding { tree: None },
        deadline: Some(0),
        notifier: Some(notifier),
    };
    ServiceLoop::new("rngd", SlotPair::new(send_slot, recv_slot), on_request)
        .with_deadlines(
            nexus_service_topology::slots::rngd::TIMER,
            // The device fixes it: the TRNG's poll delay (trng-mmio `POLL_NS`) or "at once"
            // after a word, run exactly when due.
            [DeadlineSource {
                kind: DeadlineKind::Device,
                slack_ns: 0,
                next: |s: &State| s.deadline,
                run: on_deadline,
            }],
        )
        .run(&mut state)
}

/// The Device deadline: bind the source, or one pipeline step.
fn on_deadline(state: &mut State, now: u64) {
    state.deadline = None;
    match &mut state.phase {
        Phase::Binding { tree } => match bind::bind(tree) {
            Ok((source, kind)) => {
                state.phase = Phase::Running { pipeline: Pipeline::new(source), kind };
                state.deadline = Some(now);
            }
            // init grants before it resumes: a missing window is a machine without a source.
            Err(BindStop::NotGranted) => {
                emit_line("rngd: not ready (no entropy source granted)");
                state.phase = Phase::Stopped;
            }
            Err(BindStop::Fail(line)) => {
                emit_line(line);
                state.phase = Phase::Stopped;
            }
        },
        Phase::Running { pipeline, kind } => {
            let kind = *kind;
            let (next, event) = pipeline.step();
            if let Next::After(ns) = next {
                state.deadline = Some(now.saturating_add(ns));
            }
            if let Some(event) = event {
                report(event, kind, &mut state.notifier);
            }
        }
        Phase::Stopped => {}
    }
}

/// One line per event — fixed strings, never a byte.
fn report(event: Event, kind: Kind, notifier: &mut Option<ReadyNotifier>) {
    let line = match (event, kind) {
        (Event::StartupPassed, Kind::Trng) => "rngd: trng up (startup ok)",
        // virtio-rng: the QEMU markers stay as they were.
        (Event::StartupPassed, Kind::Virtio) => return,
        (Event::Seeded, _) => {
            if let Some(notifier) = notifier.take() {
                notifier.notify();
            }
            let _ = nexus_service_entry::ready("rngd: ready");
            return;
        }
        (Event::HealthFailed(Test::Rct), Kind::Trng) => "rngd: trng health FAIL (test=rct)",
        (Event::HealthFailed(Test::Apt), Kind::Trng) => "rngd: trng health FAIL (test=apt)",
        (Event::HealthFailed(Test::Rct), Kind::Virtio) => "rngd: virtio health FAIL (test=rct)",
        (Event::HealthFailed(Test::Apt), Kind::Virtio) => "rngd: virtio health FAIL (test=apt)",
        (Event::SourceFailed(SourceFailure::NeverReady), Kind::Trng) => {
            "rngd: trng FAIL (never-ready)"
        }
        (Event::SourceFailed(SourceFailure::Stuck), Kind::Trng) => "rngd: trng FAIL (stuck)",
        (Event::SourceFailed(SourceFailure::Read), Kind::Trng) => "rngd: trng FAIL (read)",
        (Event::SourceFailed(_), Kind::Virtio) => "rngd: virtio FAIL (read)",
    };
    emit_line(line);
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let rsp = match serve::classify(request.frame) {
        Frame::Malformed { op } => serve::rsp(op, STATUS_MALFORMED, &[]),
        Frame::GetEntropy => get_entropy(state, request.sender_service_id, request.frame),
        Frame::SeedSwapKey => handle_seed_swap_key(state, request.sender_service_id, request.frame),
    };
    if !responder.reply(&rsp) {
        let _ = state.server.send(&rsp, Wait::Blocking);
    }
    // A served output may have made the next reseed block due: wake the device for it.
    if state.deadline.is_none() && state.pipeline().is_some_and(|p| p.wants_device()) {
        state.deadline = Some(nexus_abi::nsec().unwrap_or(0));
    }
}

/// `GET_ENTROPY` from the generator.
///
/// # Security
/// - Never log entropy bytes
/// - Policy check on sender_service_id
fn get_entropy(state: &mut State, sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    let allowed = |subject: u64, cap: &[u8]| {
        emit_line("rngd: policy check");
        let allowed = policyd_allows(subject, cap);
        if !allowed {
            // Audit: denial is logged by policyd; we just return status
            emit_line("rngd: entropy denied");
        }
        allowed
    };
    let rsp = serve::get_entropy(sender_service_id, frame, allowed, state.pipeline());
    if rsp.len() > 4 && rsp[4] == STATUS_OK {
        served();
        // SECURITY: Do NOT log entropy bytes!
        emit_line("rngd: entropy ok");
    }
    rsp
}

/// The first output served from a source behind rngd's window proves the owner mapped it.
fn served() {
    if !MMIO_PROOF_EMITTED.swap(true, Ordering::Relaxed) {
        emit_line("rngd: mmio window mapped ok");
    }
}

/// TASK-0333 6f-2 (ADR-0088): the pager asks for the kernel's swap key when it first needs to
/// swap. The pager's kernel identity alone (deny-by-default); a seeded key answers OK again.
fn handle_seed_swap_key(state: &mut State, sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    if frame.len() != SEED_SWAP_KEY_REQ_LEN {
        return serve::rsp(OP_SEED_SWAP_KEY, STATUS_MALFORMED, &[]);
    }
    let nonce = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    if sender_service_id != nexus_abi::service_id_from_name(b"memd") {
        emit_line("rngd: swap key denied (sender)");
        return serve::rsp_with_nonce(OP_SEED_SWAP_KEY, STATUS_DENIED, nonce, &[]);
    }
    let status = if SWAP_KEY_SEEDED.load(Ordering::Relaxed) || seed_swap_key(state.pipeline()) {
        STATUS_OK
    } else {
        STATUS_UNAVAILABLE
    };
    serve::rsp_with_nonce(OP_SEED_SWAP_KEY, status, nonce, &[])
}

/// Seeds the kernel's swap key (syscall 70, ADR-0088) from the generator, once per boot: the
/// kernel seals every record that leaves for the pager's disk under it. Without a seeded
/// generator there is no key and no swap (the kernel refuses every export). The key goes into
/// the kernel and nowhere else — the copy here is wiped, nothing of it is logged. `true` when
/// the kernel holds a key now.
fn seed_swap_key(pipeline: Option<&mut Pipeline<OsSource>>) -> bool {
    let mut key = [0u8; nexus_abi::SWAP_KEY_LEN];
    let filled = pipeline.is_some_and(|p| p.fill(&mut key).is_ok());
    let (seeded, line) = if filled {
        served();
        let installed = nexus_abi::swap_key(&key);
        match installed {
            Ok(()) => (true, "rngd: swap key seeded"),
            // The kernel holds one already (a restarted rngd): the boot's key stands.
            Err(nexus_abi::AbiError::Busy) => (true, "rngd: swap key held"),
            Err(_) => (false, "rngd: swap key refused"),
        }
    } else {
        (false, "rngd: swap key unavailable")
    };
    wipe(&mut key);
    SWAP_KEY_SEEDED.store(seeded, Ordering::Relaxed);
    emit_line(line);
    seeded
}

/// Check if the caller has the required capability via policyd.
fn policyd_allows(subject_id: u64, cap: &[u8]) -> bool {
    // RFC-0066: the shared route-based CAP_MOVE policy check
    // (`nexus_ipc::policyd::check_cap_delegated`, one `exchange::call_matching`).
    matches!(
        nexus_ipc::policyd::check_cap_delegated(subject_id, cap),
        nexus_ipc::policyd::CapDecision::Allow
    )
}

fn route_blocking(name: &[u8]) -> Option<(u32, u32)> {
    match route::route_with_nonce(name, NonceMismatchBudget::new(64)) {
        RouteRetryOutcome::Success { send_slot, recv_slot } => Some((send_slot, recv_slot)),
        _ => None,
    }
}

fn route_rngd_blocking() -> Option<KernelServer> {
    if let Some((send_slot, recv_slot)) = route_blocking(b"rngd") {
        return KernelServer::new_with_slots(recv_slot, send_slot).ok();
    }
    // Routing budget expired (slow boots — e.g. the virgl GPU bringup delays
    // init's wiring past the 2s budget). Fall back to the declared server slots init pins.
    emit_line("rngd: route fallback slots");
    KernelServer::new_with_slots(
        nexus_service_topology::slots::rngd::SERVER.recv,
        nexus_service_topology::slots::rngd::SERVER.send,
    )
    .ok()
}

fn emit_line(message: &str) {
    // One atomic `debug_write` (via `debug_println`, which also owns the verdict
    // folding): the per-byte `debug_putc` fallback tears mid-line against the
    // kernel's locked log records and DROPS the tail — a torn ready marker is a
    // red ladder gate.
    let _ = nexus_abi::debug_println(message);
}
