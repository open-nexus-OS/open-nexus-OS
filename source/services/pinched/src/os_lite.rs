// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the compute broker on the OS (RFC-0122) — one loop that waits on four endpoints
//! at once and never on a clock: the server's (requests), the done endpoint (its workers'
//! answers), the child-death endpoint and the job clock's. Whatever is pending on each is
//! drained every pass; the deciding half is `dispatch::Broker`, which this loop feeds and
//! whose effects `system::System` makes. A trusted job runs to its end on this thread — one
//! per pass, so requests are read between two of them; an untrusted one runs in its client's
//! worker process and this loop only hears of it.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/contract.rs (the deciding half); QEMU markers `SELFTEST: pinched
//!   queue ok` / `cancel ok` / `isolation ok` / `heap steady ok` and the v1 proofs kept
//!   (`determinism ok`, `bounded ok`, `svg ok`, the inet and restart chains)
//! ADR: docs/adr/0045-pinched-compute-broker-and-backends.md

mod system;
pub(crate) mod trusted;

use alloc::boxed::Box;
use core::sync::atomic::Ordering;

use nexus_ipc::budget::{self, NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::{KernelServer, Wait};

use crate::dispatch::{Broker, Verdict};
use system::System;

/// Result type for pinched operations.
pub type PinchedResult<T> = Result<T, PinchedError>;

/// Errors from the pinched service.
#[derive(Debug)]
pub enum PinchedError {
    /// IPC error.
    Ipc(&'static str),
}

impl core::fmt::Display for PinchedError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ipc(msg) => write!(f, "ipc: {}", msg),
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

/// Main service loop for pinched.
pub fn service_main_loop(notifier: ReadyNotifier) -> PinchedResult<()> {
    notifier.notify();
    let _ = nexus_service_entry::ready("pinched: ready");

    let server = route_pinched_blocking().ok_or(PinchedError::Ipc("route failed"))?;

    // The broker's own pool, for the trusted kinds. Failure is NOT fatal: those jobs then run
    // inline (the same bytes, workers reported as 0). TASK-0365 P2: as many workers as CPUs
    // the broker may run on — its role's set; the count is the pool's, never written here.
    match nexus_workpool::init() {
        Ok(workers) => {
            trusted::POOL_READY.store(true, Ordering::Release);
            emit_line(&alloc::format!("pinched: workpool ready (workers={workers})"));
        }
        Err(_) => emit_line("pinched: workpool unavailable (inline fallback)"),
    }

    nexus_abi::service_verdict_flush("pinched");

    let (server_recv, _) = server.slots();
    let mut system = System::new(server_recv).ok_or(PinchedError::Ipc("endpoints"))?;
    // The proof harness: its kernel-attributed id and the bring-up alias (the strict-exact
    // rule execd uses for the same name).
    const SID_SELFTEST_CLIENT_ALT: u64 = 0x68c1_66c3_7bcd_7154;
    let harness = nexus_abi::service_id_from_name(b"selftest-client");
    let mut broker = Broker::new([harness, SID_SELFTEST_CLIENT_ALT]);

    // TASK-0288: a transient receive error never ends the service; a long run of them marks
    // its own endpoint defect.
    let mut breaker = nexus_ipc::resilience::CircuitBreaker::new(64, 3);
    // ONE request buffer for the service's lifetime: a receive allocates nothing.
    let mut frame = alloc::vec![0u8; nexus_abi::IPC_PAYLOAD_MAX];
    loop {
        loop {
            match server.recv_request_with_meta_into(Wait::NonBlocking, &mut frame) {
                Ok((len, sender, moved)) => {
                    breaker.on_success();
                    // A moved capability is the request's object (an event endpoint, a job,
                    // a source) — never a reply endpoint: the broker answers by events.
                    let cap = moved.map(|cap| {
                        let slot = cap.slot();
                        core::mem::forget(cap);
                        slot
                    });
                    if broker.request(&mut system, sender, &frame[..len], cap) == Verdict::Crash {
                        emit_line("pinched: selftest crash requested");
                        nexus_abi::exit(101);
                    }
                }
                Err(nexus_ipc::IpcError::WouldBlock) | Err(nexus_ipc::IpcError::Timeout) => break,
                Err(nexus_ipc::IpcError::Disconnected) => {
                    emit_line("pinched: recv disconnected");
                    return Err(PinchedError::Ipc("disconnected"));
                }
                Err(_) => {
                    let (should_log, verdict) = breaker.on_error();
                    if should_log {
                        emit_line("pinched: recv error (transient)");
                    }
                    if verdict == nexus_ipc::resilience::BreakerVerdict::EndpointDefect {
                        emit_line("pinched: endpoint defect (consecutive error limit)");
                        return Err(PinchedError::Ipc("recv"));
                    }
                    break;
                }
            }
        }
        while let Some((sender, len)) = system.next_done(&mut frame) {
            broker.worker_done(&mut system, sender, &frame[..len]);
        }
        while let Some(pid) = system.next_exit() {
            broker.child_exited(&mut system, pid);
        }
        if system.clock_fired() {
            broker.clock(&mut system);
        }
        broker.flush(&mut system);
        // More trusted work waits: read the endpoints again before it runs.
        if !broker.dispatch(&mut system) {
            system.wait();
        }
    }
}

fn route_blocking(name: &[u8]) -> Option<(u32, u32)> {
    match budget::route_with_nonce(name, NonceMismatchBudget::new(64)) {
        RouteRetryOutcome::Success { send_slot, recv_slot } => Some((send_slot, recv_slot)),
        _ => None,
    }
}

fn route_pinched_blocking() -> Option<KernelServer> {
    if let Some((send_slot, recv_slot)) = route_blocking(b"pinched") {
        return KernelServer::new_with_slots(recv_slot, send_slot).ok();
    }
    // Routing budget expired (slow interactive boots — virgl bring-up can
    // push init's control-plane past the 2s budget; killed pinched on
    // `just start`). Fall back to the declared server slots init pins, the same
    // contract rngd uses.
    emit_line("pinched: route fallback slots");
    KernelServer::new_with_slots(
        nexus_service_topology::slots::pinched::SERVER.recv,
        nexus_service_topology::slots::pinched::SERVER.send,
    )
    .ok()
}

pub(crate) fn emit_line(message: &str) {
    // One atomic `debug_write` (via `debug_println`, which also owns the verdict
    // folding): the per-byte `debug_putc` fallback tears mid-line against the
    // kernel's locked log records and DROPS the tail — a torn ready marker is a
    // red ladder gate.
    let _ = nexus_abi::debug_println(message);
}
