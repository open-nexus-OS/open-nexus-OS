// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Allocation/verbosity logging helpers of the OS service entry (heap init, carve
//! events, refusals, corruption, zeroed allocs) in their `alloc-log` / plain cfg pairs.
//! Split out of `lib.rs` (module-size ratchet). Every line here is written with the heap's
//! lock given up (TASK-0111 P0): the refusal's line reads the process's figures from the
//! kernel, and nothing of that kind happens under the lock.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Internal (`pub(super)`)
//! TEST_COVERAGE: Exercised by every OS service boot (`!alloc-*` probes)

use super::*;
use core::sync::atomic::{AtomicU8, Ordering};

pub(super) fn log_alloc_init_debug(base: usize, end: usize) {
    if !probe_logs_enabled() {
        return;
    }
    debug_write_bytes(b"alloc-init svc=");
    debug_write_str(service_name());
    debug_write_bytes(b" base=0x");
    debug_write_hex(base);
    debug_write_bytes(b" end=0x");
    debug_write_hex(end);
    debug_write_byte(b'\n');
}

pub(super) fn log_alloc_event_debug(
    size: usize,
    align: usize,
    cur_before: usize,
    aligned: usize,
    cur_after: usize,
    end: usize,
    result: usize,
) {
    if !probe_logs_enabled() {
        return;
    }
    debug_write_bytes(b"alloc svc=");
    debug_write_str(service_name());
    debug_write_bytes(b" size=0x");
    debug_write_hex(size);
    debug_write_bytes(b" align=0x");
    debug_write_hex(align);
    debug_write_bytes(b" cur_before=0x");
    debug_write_hex(cur_before);
    debug_write_bytes(b" aligned=0x");
    debug_write_hex(aligned);
    debug_write_bytes(b" cur_after=0x");
    debug_write_hex(cur_after);
    debug_write_bytes(b" end=0x");
    debug_write_hex(end);
    debug_write_bytes(b" result=0x");
    debug_write_hex(result);
    debug_write_byte(b'\n');
}

/// Allocations refused since boot — the line's rate.
static ALLOC_FAILURES: AtomicUsize = AtomicUsize::new(0);

/// An allocation the kernel (or the heap's own table) refused (ADR-0118 D6):
/// `alloc-fail svc=<name> site=<alloc|alloc_zeroed> size=0x<hex> align=0x<hex>
/// why=<limit|pool|table|slots> charged=<dec> limit=<dec> mapped=<dec>` — on the 1st, 2nd,
/// 4th, 8th … refusal of the process, like the kernel's own `KINIT: mm limit`. `charged` and
/// `limit` are the process's (`mm_stats`; `limit` is `u64::MAX` for a process without one),
/// `mapped` what the heap holds.
///
/// NEVER under the heap's lock: it asks the kernel for the figures, takes the lock for
/// `mapped`, and writes a line.
pub(super) fn log_alloc_failure(site: &str, layout: Layout, refusal: crate::carve::Refusal) {
    let nth = ALLOC_FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
    if !nth.is_power_of_two() {
        return;
    }
    let said = crate::carve::report(&global_alloc::Kernel, refusal);
    let mapped = heap_stats().mapped;
    debug_write_bytes(b"alloc-fail svc=");
    debug_write_str(service_name());
    debug_write_bytes(b" site=");
    debug_write_str(site);
    debug_write_bytes(b" size=0x");
    debug_write_hex(layout.size());
    debug_write_bytes(b" align=0x");
    debug_write_hex(layout.align());
    debug_write_bytes(b" why=");
    debug_write_str(said.refusal.why.name());
    debug_write_bytes(b" charged=");
    debug_write_dec(said.charged);
    debug_write_bytes(b" limit=");
    debug_write_dec(said.limit);
    debug_write_bytes(b" mapped=");
    debug_write_dec(mapped as u64);
    debug_write_byte(b'\n');
    #[cfg(feature = "alloc-log")]
    {
        nexus_log::error("alloc", |line| {
            line.text("alloc-fail svc=");
            line.text(service_name());
            line.text(" site=");
            line.text(site);
            line.text(" size=");
            line.hex(layout.size() as u64);
            line.text(" align=");
            line.hex(layout.align() as u64);
            line.text(" why=");
            line.text(said.refusal.why.name());
            line.kv_dec(" want", said.refusal.want as u64);
            line.kv_dec(" charged", said.charged);
            line.kv_dec(" limit", said.limit);
            line.kv_dec(" mapped", mapped as u64);
        });
    }
}

pub(super) fn log_alloc_zero_debug(size: usize, align: usize, result: usize, phase: &str) {
    if !probe_logs_enabled() {
        return;
    }
    debug_write_bytes(b"alloc-zero svc=");
    debug_write_str(service_name());
    debug_write_bytes(b" ");
    debug_write_str(phase);
    debug_write_bytes(b" size=0x");
    debug_write_hex(size);
    debug_write_bytes(b" align=0x");
    debug_write_hex(align);
    debug_write_bytes(b" result=0x");
    debug_write_hex(result);
    debug_write_byte(b'\n');
}

/// A carve that lies in no ONE extent: `extents` are registered, the carver's `taken` moved
/// from `cur_before` to `cur_after`.
pub(super) fn log_alloc_corruption(
    addr: usize,
    size: usize,
    extents: usize,
    cur_before: usize,
    cur_after: usize,
) {
    debug_write_bytes(b"alloc-corrupt addr=0x");
    debug_write_hex(addr);
    debug_write_bytes(b" size=0x");
    debug_write_hex(size);
    debug_write_bytes(b" extents=0x");
    debug_write_hex(extents);
    debug_write_bytes(b" cur_before=0x");
    debug_write_hex(cur_before);
    debug_write_bytes(b" cur_after=0x");
    debug_write_hex(cur_after);
    debug_write_byte(b'\n');
    #[cfg(feature = "alloc-log")]
    {
        nexus_log::error("alloc", |line| {
            line.text("alloc-corrupt addr=");
            line.hex(addr as u64);
            line.text(" size=");
            line.hex(size as u64);
            line.text(" extents=");
            line.hex(extents as u64);
        });
    }
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub(super) fn probe_logs_enabled() -> bool {
    static STATE: AtomicU8 = AtomicU8::new(2);
    match STATE.load(Ordering::Relaxed) {
        0 => false,
        1 => true,
        _ => {
            let enabled = option_env!("INIT_LITE_LOG_TOPICS")
                .map(|spec| spec.split(',').any(|token| token.trim().eq_ignore_ascii_case("probe")))
                .unwrap_or(false);
            STATE.store(if enabled { 1 } else { 0 }, Ordering::Relaxed);
            enabled
        }
    }
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
pub(super) fn probe_logs_enabled() -> bool {
    false
}

/// One-time per-process verbosity setup from the build-time `INIT_LITE_LOG_TOPICS` knob.
/// A `trace` or `verbose` token re-enables developer breadcrumbs (`debug_trace`) and lifts
/// the `nexus_log` floor to Debug; without it the process stays quiet (Warn/Info). This is
/// the "flags" path: detail is one rebuild-time token away, never deleted.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub(super) fn configure_verbosity_from_env() {
    if crate::verbose_build() {
        nexus_abi::set_debug_trace(true);
        #[cfg(feature = "alloc-log")]
        nexus_log::set_max_level(nexus_log::Level::Debug);
    }
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
pub(super) fn configure_verbosity_from_env() {}

#[cfg(feature = "alloc-log")]
pub(super) fn log_alloc_init(base: usize, end: usize) {
    if ALLOC_LOG_COUNT.fetch_add(1, Ordering::Relaxed) >= ALLOC_LOG_LIMIT {
        return;
    }
    log_alloc_init_debug(base, end);
    nexus_log::info("alloc", |line| {
        line.text("alloc-init base=");
        line.hex(base as u64);
        line.text(" end=");
        line.hex(end as u64);
    });
}

#[cfg(not(feature = "alloc-log"))]
pub(super) fn log_alloc_init(base: usize, end: usize) {
    if ALLOC_LOG_COUNT.fetch_add(1, Ordering::Relaxed) >= ALLOC_LOG_LIMIT {
        return;
    }
    log_alloc_init_debug(base, end);
}

#[cfg(feature = "alloc-log")]
pub(super) fn log_alloc_event(
    size: usize,
    align: usize,
    cur_before: usize,
    aligned: usize,
    cur_after: usize,
    end: usize,
    result: usize,
) {
    if ALLOC_LOG_COUNT.fetch_add(1, Ordering::Relaxed) >= ALLOC_LOG_LIMIT {
        return;
    }
    log_alloc_event_debug(size, align, cur_before, aligned, cur_after, end, result);
    nexus_log::info("alloc", |line| {
        line.text("alloc size=");
        line.hex(size as u64);
        line.text(" align=");
        line.hex(align as u64);
        line.text(" cur_before=");
        line.hex(cur_before as u64);
        line.text(" aligned=");
        line.hex(aligned as u64);
        line.text(" cur_after=");
        line.hex(cur_after as u64);
        line.text(" end=");
        line.hex(end as u64);
        line.text(" result=");
        line.hex(result as u64);
    });
}

#[cfg(not(feature = "alloc-log"))]
pub(super) fn log_alloc_event(
    size: usize,
    align: usize,
    cur_before: usize,
    aligned: usize,
    cur_after: usize,
    end: usize,
    result: usize,
) {
    if ALLOC_LOG_COUNT.fetch_add(1, Ordering::Relaxed) >= ALLOC_LOG_LIMIT {
        return;
    }
    log_alloc_event_debug(size, align, cur_before, aligned, cur_after, end, result);
}

#[cfg(feature = "alloc-log")]
pub(super) fn log_alloc_zeroed(size: usize, align: usize, result: usize) {
    if ALLOC_ZERO_LOG_COUNT.fetch_add(1, Ordering::Relaxed) >= ALLOC_ZERO_LOG_LIMIT {
        return;
    }
    log_alloc_zero_debug(size, align, result, "pre");
    nexus_log::info("alloc", |line| {
        line.text("alloc-zero size=");
        line.hex(size as u64);
        line.text(" align=");
        line.hex(align as u64);
        line.text(" result=");
        line.hex(result as u64);
    });
}

#[cfg(not(feature = "alloc-log"))]
pub(super) fn log_alloc_zeroed(size: usize, align: usize, result: usize) {
    if ALLOC_ZERO_LOG_COUNT.fetch_add(1, Ordering::Relaxed) >= ALLOC_ZERO_LOG_LIMIT {
        return;
    }
    log_alloc_zero_debug(size, align, result, "pre");
}
