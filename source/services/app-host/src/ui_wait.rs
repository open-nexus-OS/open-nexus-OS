// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the waits the UI thread itself sits in (TASK-0367 P5). A DSL effect's service call
//! no longer waits (`svc_calls.rs`): from sending to resuming is NOT a block — the loop goes on.
//! What still waits is named here and timed: an exchange that waits for its answer
//! (`svc_call::exchange`: the app record, the wall clock, the clipboard's chord). The line
//! `apphost: ui wait (longest_us= site= blocking= pending_max= deferred=)` rides the frame
//! arena's report; `blocking=` counts the waiting exchanges after the event loop is armed — the
//! structural number (0 is the end state for effects), `longest_us` the best-effort one (target
//! 2 ms), `deferred=` the exchanges that did not start because effect calls were in flight on
//! the shared inbox (their work owed or a fallback, `svc_calls.rs`).
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `apphost: ui wait (` on the app ladder

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Where the UI thread waited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Site {
    /// An exchange that waits for its answer.
    Blocking,
}

static ARMED: AtomicBool = AtomicBool::new(false);
static LONGEST_US: AtomicU64 = AtomicU64::new(0);
static BLOCKING: AtomicU64 = AtomicU64::new(0);
static PENDING_MAX: AtomicU64 = AtomicU64::new(0);
static DEFERRED: AtomicU64 = AtomicU64::new(0);

/// The event loop is armed: from now on every wait counts.
pub(crate) fn arm() {
    ARMED.store(true, Ordering::Relaxed);
}

/// Whether the event loop is armed (effects are sent without waiting from then on).
pub(crate) fn armed() -> bool {
    ARMED.load(Ordering::Relaxed)
}

/// Runs `wait` and, once the loop is armed, counts and times it at `site`.
pub(crate) fn timed<T>(site: Site, wait: impl FnOnce() -> T) -> T {
    if !armed() {
        return wait();
    }
    let start = nexus_abi::nsec().unwrap_or(0);
    let out = wait();
    let us = nexus_abi::nsec().unwrap_or(start).saturating_sub(start) / 1_000;
    match site {
        Site::Blocking => {
            BLOCKING.fetch_add(1, Ordering::Relaxed);
        }
    }
    LONGEST_US.fetch_max(us, Ordering::Relaxed);
    out
}

/// Notes how many effect plans wait on an answer now.
pub(crate) fn note_pending(plans: usize) {
    PENDING_MAX.fetch_max(plans as u64, Ordering::Relaxed);
}

/// Notes a waiting exchange that did not start: effect calls were in flight on the inbox.
pub(crate) fn note_deferred() {
    DEFERRED.fetch_add(1, Ordering::Relaxed);
}

/// The line, said with the frame arena's report.
pub(crate) fn report() {
    let mut m = alloc::string::String::new();
    let _ = core::fmt::write(
        &mut m,
        format_args!(
            "apphost: ui wait (longest_us={} site=blocking blocking={} pending_max={} deferred={})",
            LONGEST_US.load(Ordering::Relaxed),
            BLOCKING.load(Ordering::Relaxed),
            PENDING_MAX.load(Ordering::Relaxed),
            DEFERRED.load(Ordering::Relaxed)
        ),
    );
    crate::proof_line::raw_marker(&m);
}
