// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the heap cursor's monotonicity tripwire, split out of `lib.rs`
//! under the structure ratchet (TASK-0077C P2b).
//!
//! The heap's cursor jumps from extent to extent since the heap grows (TASK-0111 P0), so what
//! is watched is the carver's `taken` — the bytes carved since boot (`crate::carve`), compared
//! at every carve under the heap's lock and reported with the lock given up.
//! That count only ever moves forward. One that moves BACKWARDS means the
//! allocator's own state was overwritten — a stack cliff into `.bss`, say —
//! and that is the root of overlapping allocations and of corruption that
//! reads as impossible. Checked on every allocation, reported once, loudly.
//! It lives beside the allocator rather than inside it because it is a
//! DIAGNOSTIC: it observes the allocator and never decides anything for it.
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: fires only on corruption; exercised by every OS boot not firing

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::debug_write::{debug_write_byte, debug_write_bytes, debug_write_hex, debug_write_str};
use crate::os::service_name;

/// Task #14 tripwire: the carver's `taken` is MONOTONE by construction. A
/// count that moves backwards means the allocator state was overwritten
/// (e.g. a stack cliff into .bss) — the root of overlapping allocations
/// and "impossible" data corruption. Checked on every alloc; violation
/// is reported once, loudly.
static LAST_CURSOR: AtomicUsize = AtomicUsize::new(0);
static CURSOR_REGRESSED: AtomicBool = AtomicBool::new(false);

/// A carve moved the count from `before` to `after`: `Some(last)` when `before` is less than
/// what the carve before it left. UNDER the heap's lock — two threads that compared after
/// giving it up would see each other's counts out of order and report what never happened.
#[must_use]
pub(crate) fn regressed(before: usize, after: usize) -> Option<usize> {
    let last = LAST_CURSOR.swap(after, Ordering::Relaxed);
    (before < last).then_some(last)
}

/// Says a regression, once per process. With the heap's lock given up.
pub(crate) fn say_regressed(last: usize, now: usize) {
    if !CURSOR_REGRESSED.swap(true, Ordering::AcqRel) {
        debug_write_bytes(b"!alloc-cursor-regressed svc=");
        debug_write_str(service_name());
        debug_write_bytes(b" prev=0x");
        debug_write_hex(last);
        debug_write_bytes(b" now=0x");
        debug_write_hex(now);
        debug_write_byte(b'\n');
    }
}
