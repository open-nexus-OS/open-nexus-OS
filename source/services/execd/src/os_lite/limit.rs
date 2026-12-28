// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the birth of every process execd starts (ADR-0118, ADR-0082): killable, with the
//! memory limit the memory authority's rule gives an app on this machine
//! (`memd::limit::for_app`). execd applies the rule itself at each spawn — no launch waits for
//! memd — and the kernel keeps the number for the life of the process. The machine's size is
//! read once (`mm_stats`), the first time a process is started. An app's declared need is a grant
//! policyd holds for it (`crate::app_need`); the first app's limit, and every declared one, is
//! said on the console.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rule in `memd::limit`, the need in `crate::app_need` and the word in
//!   `nexus_abi::Birth` (host); every app launch of the QEMU ladder (the kernel refuses a
//!   killable birth without a limit), `execd: app limit (app=`, `SELFTEST: heap limit refuse ok (`

use alloc::string::String;
use core::num::NonZeroU64;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use nexus_abi::{Birth, DebugLine};

/// The machine's memory in bytes; 0 until it was read.
static TOTAL_BYTES: AtomicU64 = AtomicU64::new(0);

/// The pool's size, read once. A read the kernel refuses answers 0 and is asked again at the
/// next spawn: the rule then gives one page, which starts nothing — never an unlimited app.
pub(super) fn total_bytes() -> u64 {
    let known = TOTAL_BYTES.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let read =
        nexus_abi::mm_stats().map_or(0, |stats| stats.total.saturating_mul(nexus_abi::FRAME_BYTES));
    TOTAL_BYTES.store(read, Ordering::Relaxed);
    read
}

/// The limit of a process execd starts. `need_mib` is what the app's manifest declares and
/// policyd granted; `None`: nothing declared, or no answer.
pub(super) fn of_app(need_mib: Option<u32>) -> NonZeroU64 {
    memd::limit::for_app(total_bytes(), need_mib)
}

/// The birth of a process execd starts: killable, limited.
pub(super) fn app_birth(need_mib: Option<u32>) -> Birth {
    Birth::app(of_app(need_mib))
}

/// The birth of the process an app runs in: its limit from the grants policyd answered with —
/// no answer is no need, never no limit. A process that is no app's gets the default.
pub(super) fn birth_of(app: Option<&[u8]>, grants: Option<&[String]>) -> Birth {
    static SAID: AtomicBool = AtomicBool::new(false);
    let need = crate::app_need::need_mib(grants);
    let limit = of_app(need);
    if let Some(app) = app.and_then(|app| core::str::from_utf8(app).ok()) {
        // RFC-0068: the default is one fact of the machine and said once; a need is the app's.
        if !SAID.swap(true, Ordering::Relaxed) || need.is_some() {
            DebugLine::new()
                .put(b"execd: app limit (app=")
                .str(app)
                .put(b" need=")
                .u64(u64::from(need.unwrap_or(0)))
                .put(b" limit=")
                .u64(limit.get())
                .put(b")")
                .emit();
        }
    }
    Birth::app(limit)
}
