// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! OS-lite backend for rngd — single entropy authority.
//!
//! SECURITY INVARIANTS:
//! - Entropy bytes are NEVER logged
//! - All requests are policy-gated via sender_service_id
//! - Requests are bounded to MAX_ENTROPY_BYTES

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use nexus_ipc::route;
use nexus_ipc::route::{NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::service_loop::{Request, Responder, ServiceLoop};
use nexus_ipc::{KernelServer, Server as _, Wait};
use nexus_service_topology::SlotPair;

use crate::protocol::*;
use crate::MAX_ENTROPY_BYTES;

/// Flag to emit MMIO proof marker only once (proves designated owner service mapped its window).
static MMIO_PROOF_EMITTED: AtomicBool = AtomicBool::new(false);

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

/// Main service loop for rngd.
///
/// # Security
/// - All entropy requests are policy-gated via `policyd` OP_CHECK_CAP.
/// - Entropy bytes are NEVER logged.
/// - Bounded requests only (max 256 bytes).
pub fn service_main_loop(notifier: ReadyNotifier) -> RngdResult<()> {
    // Signal readiness to init (service started).
    notifier.notify();

    // Emit readiness marker early to keep `scripts/qemu-test.sh` marker ordering stable.
    let _ = nexus_service_entry::ready("rngd: ready");

    // Route to get our IPC endpoint.
    let server = route_rngd_blocking().ok_or(RngdError::Ipc("route failed"))?;

    // RFC-0068: emit rngd's folded bring-up markers as one `rngd N/N` grid line before the loop,
    // so the service is visible as a group (expand with `NEXUS_LOG_EXPAND=rngd`); proof prints raw.
    nexus_abi::service_verdict_flush("rngd");
    // The loop serves the routed (or declared fallback) pair; transient errors continue, a
    // disconnected or defective endpoint ends the service with one line.
    let (recv_slot, send_slot) = server.slots();
    let mut state = State { server };
    ServiceLoop::new("rngd", SlotPair::new(send_slot, recv_slot), on_request).run(&mut state)
}

/// What the loop's request handler works on.
struct State {
    /// The cap-less answer (the bring-up form): sent on the server's SEND half.
    server: KernelServer,
}

fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let rsp = handle_frame(request.sender_service_id, request.frame);
    if !responder.reply(&rsp) {
        let _ = state.server.send(&rsp, Wait::Blocking);
    }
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

/// Handle an incoming IPC frame.
///
/// # Security
/// - Never log entropy bytes
/// - Policy check on sender_service_id
fn handle_frame(sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    // Validate magic and version
    if frame.len() < MIN_FRAME_LEN || frame[0] != MAGIC0 || frame[1] != MAGIC1 {
        return rsp(OP_GET_ENTROPY, STATUS_MALFORMED, &[]);
    }

    let version = frame[2];
    let op = frame[3];

    if version != VERSION {
        return rsp(op, STATUS_MALFORMED, &[]);
    }

    match op {
        OP_GET_ENTROPY => handle_get_entropy(sender_service_id, frame),
        OP_SEED_SWAP_KEY => handle_seed_swap_key(sender_service_id, frame),
        _ => rsp(op, STATUS_MALFORMED, &[]),
    }
}

/// The kernel's swap key is seeded (this boot).
static SWAP_KEY_SEEDED: AtomicBool = AtomicBool::new(false);

/// TASK-0333 6f-2 (ADR-0088): the pager asks for the kernel's swap key when it first needs to
/// swap — by then the entropy device is granted (it is not yet when this service starts). The
/// pager's kernel identity alone (deny-by-default); a seeded key answers OK again.
fn handle_seed_swap_key(sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    if frame.len() != SEED_SWAP_KEY_REQ_LEN {
        return rsp(OP_SEED_SWAP_KEY, STATUS_MALFORMED, &[]);
    }
    let nonce = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    if sender_service_id != nexus_abi::service_id_from_name(b"memd") {
        emit_line("rngd: swap key denied (sender)");
        return rsp_with_nonce(OP_SEED_SWAP_KEY, STATUS_DENIED, nonce, &[]);
    }
    let status = if SWAP_KEY_SEEDED.load(Ordering::Relaxed) || seed_swap_key() {
        STATUS_OK
    } else {
        STATUS_UNAVAILABLE
    };
    rsp_with_nonce(OP_SEED_SWAP_KEY, status, nonce, &[])
}

fn handle_get_entropy(sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    // GET_ENTROPY request: [MAGIC0, MAGIC1, VERSION, OP, nonce:u32le, n:u16le]
    if frame.len() != GET_ENTROPY_REQ_LEN {
        return rsp(OP_GET_ENTROPY, STATUS_MALFORMED, &[]);
    }

    let nonce = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    let n = u16::from_le_bytes([frame[8], frame[9]]) as usize;

    // Bounds check
    if n == 0 || n > MAX_ENTROPY_BYTES {
        return rsp_with_nonce(OP_GET_ENTROPY, STATUS_OVERSIZED, nonce, &[]);
    }

    // Policy check via policyd
    emit_line("rngd: policy check");
    if !policyd_allows(sender_service_id, CAP_RNG_ENTROPY) {
        // Audit: denial is logged by policyd; we just return status
        emit_line("rngd: entropy denied");
        return rsp_with_nonce(OP_GET_ENTROPY, STATUS_DENIED, nonce, &[]);
    }

    // Read entropy from virtio-rng
    // NOTE: In real implementation, we would use the rng-virtio library here.
    // For bring-up, we use a simplified entropy source.
    match read_entropy_from_device(n) {
        Ok(entropy) => {
            // SECURITY: Do NOT log entropy bytes!
            emit_line("rngd: entropy ok");
            rsp_with_nonce(OP_GET_ENTROPY, STATUS_OK, nonce, &entropy)
        }
        Err(_) => rsp_with_nonce(OP_GET_ENTROPY, STATUS_UNAVAILABLE, nonce, &[]),
    }
}

/// Read entropy from the virtio-rng device.
///
/// # Security
/// - Entropy bytes are NEVER logged
fn read_entropy_from_device(n: usize) -> Result<Vec<u8>, rng_virtio::RngError> {
    // DeviceMmio cap is distributed by init (policy-gated) into a deterministic slot.
    const MMIO_CAP_SLOT: u32 = nexus_service_topology::DEVICE_MMIO_SLOT;
    const MAX_SLOTS: usize = 1;

    // RFC-0085: the kernel picks the window va (`mmio_map_auto` inside).
    let result = rng_virtio::read_entropy_via_virtio_mmio(MMIO_CAP_SLOT, MAX_SLOTS, n);

    // Emit proof marker on first successful read (proves owner service mapped its MMIO window).
    if result.is_ok() && !MMIO_PROOF_EMITTED.swap(true, Ordering::Relaxed) {
        emit_line("rngd: mmio window mapped ok");
    }

    result
}

/// Seeds the kernel's swap key (syscall 70, ADR-0088) from the entropy device, once per boot:
/// the kernel seals every record that leaves for the pager's disk under it. Without entropy
/// there is no key and no swap (the kernel refuses every export). The key goes into the kernel
/// and nowhere else — both copies here are wiped, nothing of it is logged. `true` when the
/// kernel holds a key now.
fn seed_swap_key() -> bool {
    let (seeded, line) = match read_entropy_from_device(nexus_abi::SWAP_KEY_LEN) {
        Ok(mut bytes) => {
            let mut key = [0u8; nexus_abi::SWAP_KEY_LEN];
            let whole = bytes.len() == key.len();
            if whole {
                key.copy_from_slice(&bytes);
            }
            wipe(&mut bytes);
            let installed = if whole {
                nexus_abi::swap_key(&key)
            } else {
                Err(nexus_abi::AbiError::InvalidArgument)
            };
            wipe(&mut key);
            match installed {
                Ok(()) => (true, "rngd: swap key seeded"),
                // The kernel holds one already (a restarted rngd): the boot's key stands.
                Err(nexus_abi::AbiError::Busy) => (true, "rngd: swap key held"),
                Err(_) => (false, "rngd: swap key refused"),
            }
        }
        Err(_) => (false, "rngd: swap key unavailable"),
    };
    SWAP_KEY_SEEDED.store(seeded, Ordering::Relaxed);
    emit_line(line);
    seeded
}

/// Overwrite a secret; `black_box` keeps the stores (the buffer is read "afterwards").
fn wipe(bytes: &mut [u8]) {
    bytes.fill(0);
    core::hint::black_box(bytes);
}

/// Check if the caller has the required capability via policyd.
fn policyd_allows(subject_id: u64, cap: &[u8]) -> bool {
    // RFC-0066: the shared route-based CAP_MOVE policy check
    // (`nexus_ipc::policyd::check_cap_delegated`, one `exchange::call_matching`). The ~140-line
    // hand-rolled copy went with RFC-0066; the reply-buffer plumbing it needed was threaded
    // through four signatures for nothing until TASK-0054C P2-d removed it.
    matches!(
        nexus_ipc::policyd::check_cap_delegated(subject_id, cap),
        nexus_ipc::policyd::CapDecision::Allow
    )
}

fn rsp(op: u8, status: u8, value: &[u8]) -> Vec<u8> {
    // Response: [MAGIC0, MAGIC1, VERSION, OP|0x80, STATUS, val...]
    let mut out = Vec::with_capacity(5 + value.len());
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(op | OP_RESPONSE);
    out.push(status);
    out.extend_from_slice(value);
    out
}

fn rsp_with_nonce(op: u8, status: u8, nonce: u32, value: &[u8]) -> Vec<u8> {
    // Response: [MAGIC0, MAGIC1, VERSION, OP|0x80, STATUS, nonce:u32le, val...]
    let mut out = Vec::with_capacity(9 + value.len());
    out.push(MAGIC0);
    out.push(MAGIC1);
    out.push(VERSION);
    out.push(op | OP_RESPONSE);
    out.push(status);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(value);
    out
}

fn emit_line(message: &str) {
    // One atomic `debug_write` (via `debug_println`, which also owns the verdict
    // folding): the per-byte `debug_putc` fallback tears mid-line against the
    // kernel's locked log records and DROPS the tail — a torn ready marker is a
    // red ladder gate.
    let _ = nexus_abi::debug_println(message);
}
