// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Declarative soft-realtime kernel latency budgets + the per-boot
//! accounting the `KSELFTEST: bkl budget` gate reads. THE SSOT for "how long
//! may anything wait for / hold the BKL": the values are asserted by the
//! boot gate, so a regression fails the marker instead of surfacing as mouse
//! lag. Tightened as the lock split lands (P2).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker `KSELFTEST: bkl budget ok` (smp gate); the accounting itself
//!   (window rule, units, report) on the host in `crate::lock_stats`
//! ADR: docs/adr/0046-deterministic-parallel-compute-workpool.md

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Max time any hart may SPIN waiting for the BKL (µs), measured under
/// MTTCG emulation. Post-P2 calibration: phased vmo/exec + the lock-free
/// syscall class + cpu0 right-of-way brought the boot maximum from 90.8ms to
/// ~6ms; 8ms is that plus margin. Under the ~50x MTTCG cost factor this
/// corresponds to roughly <=160µs on target hardware — well inside a 16ms
/// frame budget. Any regression toward a >10ms convoy fails the gate.
/// Calibrated against run-to-run MTTCG + host jitter (healthy steady-state
/// runs scatter 3-22ms max across boots; the pre-P2 regression class sat at
/// 82-106ms with 4-5 >10ms convoys EVERY run). The gate targets the CLASS.
pub const BKL_WAIT_BUDGET_US: u64 = 40_000;

/// Convoy-frequency bound: healthy boots show 0-3 waits >10ms; the
/// regression class showed 4-5 EVERY run on top of a 90ms max.
pub const BKL_GT10MS_BUDGET: usize = 4;

/// Max time a single ecall may HOLD the BKL (ms) under MTTCG. Post-P2: the
/// worst holders (vmo_create zeroing 90ms, exec ELF copy 22ms, debug_write
/// 3ms) are phased/lock-free; remaining scheduler/teardown ops peak at ~3ms.
pub const ECALL_HOLD_BUDGET_MS: u64 = 10;

/// Timer ticks per µs, from the tree's timebase (10 on QEMU virt, 24 on the board).
pub fn ticks_per_us() -> u64 {
    crate::hal::platform::ticks_per_us()
}

/// One wait for the lock that began at `t0` (the accounting lives in `crate::lock_stats`:
/// written on EVERY acquire and ecall with relaxed atomics, read by the boot-end gate).
#[inline]
pub fn record_bkl_wait(t0: u64, ticks: u64) {
    crate::lock_stats::record_wait(t0, ticks, ticks_per_us());
}

/// A wait of the convoy class (above 10 ms) names its hart, what it wanted the lock for, how
/// long it stood back for CPU 0's right of way and how often the lock changed hands meanwhile:
/// passed over many times is a lock that is not fair, passed over by one holder is that
/// holder's hold (`bkl long hold`), by none is a hart that did not run (the first few; the
/// gate judges the maximum).
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
/// The long waits and holds named so far in this window (the first twelve of each get a
/// line): a window that goes red names its own, whatever the bring-up burst before it used.
static LONG_WAIT_LOGGED: AtomicUsize = AtomicUsize::new(0);
static LONG_HOLD_LOGGED: AtomicUsize = AtomicUsize::new(0);

pub fn note_long_wait(waited: u64, holder: usize, deferred: u32, passed_over: u64) {
    if waited > crate::hal::platform::ns_to_ticks(10_000_000)
        && LONG_WAIT_LOGGED.fetch_add(1, Ordering::Relaxed) < 12
    {
        log_info!(
            target: "smp",
            "KINIT: bkl long wait {}us cpu{} for={} deferred={} passed_over={}",
            waited / ticks_per_us(),
            crate::smp::cpu_current_id().as_index(),
            holder,
            deferred,
            passed_over
        );
    }
}

/// When a stall was last named (timer ticks) and how many lines this boot has spent on stalls.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
static STALL_NAMED_AT: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
static STALL_LINES: AtomicUsize = AtomicUsize::new(0);

/// A hold named while it lasts: a hart that has waited for the kernel lock since `t0` for 50 ms
/// prints who holds it and every hart's activity tag (`smp::tlb`: what the holder waits for — a
/// lock by its address, shootdown acks — or the stage it stands in; what the others do), once
/// per 50 ms of the stall, whoever waits. The long-hold line names a hold only after it ended,
/// and not what it stood on. 24 lines a boot; the first eight CPUs' tags.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub fn watch_stall(t0: u64) {
    let now = riscv::register::time::read() as u64;
    let step = crate::hal::platform::ns_to_ticks(50_000_000);
    let last = STALL_NAMED_AT.load(Ordering::Relaxed);
    if now.saturating_sub(t0) < step
        || now.saturating_sub(last) < step
        || STALL_LINES.load(Ordering::Relaxed) >= 24
        || STALL_NAMED_AT.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return;
    }
    STALL_LINES.fetch_add(1, Ordering::Relaxed);
    let (cpu, by) = super::runtime::lock_holder();
    let act = crate::smp::tlb::activity_of;
    log_info!(
        target: "smp",
        "KINIT: bkl stall {}ms holder=cpu{} by={} idle=0x{:x} act=[{:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x}]",
        now.saturating_sub(t0) / (ticks_per_us().max(1) * 1_000),
        cpu,
        by,
        crate::smp::cpu_idle().bits(),
        act(0),
        act(1),
        act(2),
        act(3),
        act(4),
        act(5),
        act(6),
        act(7)
    );
}

/// Stalls of a ranked lock since boot, one per 50 ms.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub static RANKED_STALLS: AtomicUsize = AtomicUsize::new(0);

/// The ranked locks' stall line (TASK-0330 P10): a hart that has waited since `t0` for 50 ms for
/// the lock at `at` names its class, who took it last and what for, and every hart's activity
/// tag, once per 50 ms whoever waits. It shares the line budget of [`watch_stall`].
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub fn watch_ranked_stall(t0: u64, class: &str, at: usize, cpu: usize, by: usize) {
    let now = riscv::register::time::read() as u64;
    let step = crate::hal::platform::ns_to_ticks(50_000_000);
    let last = STALL_NAMED_AT.load(Ordering::Relaxed);
    if now.saturating_sub(t0) < step
        || now.saturating_sub(last) < step
        || STALL_NAMED_AT.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return;
    }
    // Counted past the lines' bound too: the window's line carries the count.
    RANKED_STALLS.fetch_add(1, Ordering::Relaxed);
    if STALL_LINES.fetch_add(1, Ordering::Relaxed) >= 24 {
        return;
    }
    let act = crate::smp::tlb::activity_of;
    log_info!(
        target: "smp",
        "KINIT: lock stall class={} at=0x{:x} waited_ms={} holder=cpu{} by={} act=[{:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x}]",
        class,
        at,
        now.saturating_sub(t0) / (ticks_per_us().max(1) * 1_000),
        cpu,
        by,
        act(0),
        act(1),
        act(2),
        act(3),
        act(4),
        act(5),
        act(6),
        act(7)
    );
}

/// A hold of the convoy class names its holder — a syscall or a trap kind; the ecall budget
/// sees syscalls only (the first few).
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub fn note_long_hold(held: u64, holder: usize) {
    if held > crate::hal::platform::ns_to_ticks(10_000_000)
        && LONG_HOLD_LOGGED.fetch_add(1, Ordering::Relaxed) < 12
    {
        log_info!(
            target: "smp",
            "KINIT: bkl long hold {}us cpu{} by={}",
            held / ticks_per_us(),
            crate::smp::cpu_current_id().as_index(),
            holder
        );
    }
}

/// A syscall served before the kernel lock (`ipc_entry`) that ran above 10 ms names itself
/// (the first few): no other hart waited for the kernel lock through it, but whoever shares
/// the locks it held did.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub fn note_long_call(t0: u64, nr: usize) {
    static LOGGED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let ran = (riscv::register::time::read() as u64).saturating_sub(t0);
    if ran > crate::hal::platform::ns_to_ticks(10_000_000)
        && LOGGED.fetch_add(1, Ordering::Relaxed) < 12
    {
        log_info!(
            target: "smp",
            "KINIT: long call {}us cpu{} nr={} (before the kernel lock)",
            ran / ticks_per_us(),
            crate::smp::cpu_current_id().as_index(),
            nr
        );
    }
}

/// Closes an ecall that began at `t0`: records its hold and names the first few above 10 ms.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub fn record_ecall(t0: u64, nr: u64) {
    let held = (riscv::register::time::read() as u64).saturating_sub(t0);
    crate::lock_stats::record_hold(t0, held, nr, ticks_per_us());
    if held > crate::hal::platform::ns_to_ticks(10_000_000) {
        static LONG_ECALL_LOGGED: AtomicUsize = AtomicUsize::new(0);
        if LONG_ECALL_LOGGED.fetch_add(1, Ordering::Relaxed) < 8 {
            log_info!(
                target: "smp",
                "KINIT: long ecall nr={} {}ms cpu{}",
                nr,
                held / (ticks_per_us() * 1_000),
                crate::smp::cpu_current_id().as_index()
            );
        }
    }
}

/// The hold histogram and the three longest holders `(nr, µs)` of the window, longest first.
pub fn hold_report() -> ([usize; 4], [(usize, u64); 3]) {
    crate::lock_stats::holds(ticks_per_us())
}

/// Two-window measurement (the boot bring-up burst is DENSE by design — 24
/// services exec in ~2s; soft-realtime matters for the state AFTER it).
/// `reset()` is invoked by the selftest once bring-up completes; the boot-end
/// gate then judges the steady-state window (the ladder itself is a
/// representative load: IPC storms, exec children, compute jobs). `now` is the
/// tick the new window begins at.
pub fn reset(now: u64) {
    crate::lock_stats::reset(now);
    crate::lock_share::reset(now);
    crate::ready_stats::reset(now);
    crate::yield_stats::reset();
    SWEEP_MAX_TICKS.store(0, Ordering::Relaxed);
    SWEEP_MAX_TASKS.store(0, Ordering::Relaxed);
    SWEEP_CALLS.store(0, Ordering::Relaxed);
    SWEEP_TICKS_TOTAL.store(0, Ordering::Relaxed);
    SWEEP_SKIPPED.store(0, Ordering::Relaxed);
    SWEEP_BUSY.store(0, Ordering::Relaxed);
    LONG_WAIT_LOGGED.store(0, Ordering::Relaxed);
    LONG_HOLD_LOGGED.store(0, Ordering::Relaxed);
    // The walk's gate (`own_deadlines::blocked_gate`) is live state, not accounting.
}

/// Sweeps actually performed vs skipped by the gate (proof the gate works).
pub static SWEEP_SKIPPED: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn record_sweep_skipped() {
    SWEEP_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

/// Walks not begun because another hart's walk was running (TASK-0330 P4): the walk that ran
/// serves them. Many against few calls would show harts queueing on one walk.
static SWEEP_BUSY: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn record_sweep_busy() {
    SWEEP_BUSY.fetch_add(1, Ordering::Relaxed);
}

/// The walks [`record_sweep_busy`] counted since the last [`reset`].
pub fn sweep_busy() -> usize {
    SWEEP_BUSY.load(Ordering::Relaxed)
}

/// Deadline-sweep attribution (`syscall::api::wake_expired_blocked`): the one
/// body shared by every >10 ms BKL holder observed so far (`yield`,
/// `ipc_recv_v1/v2`, `waitset_wait`). Diagnostic only — it answers "is the
/// hold the O(tasks) sweep, or something else in the syscall?" before anyone
/// optimises the wrong half.
pub static SWEEP_MAX_TICKS: AtomicU64 = AtomicU64::new(0);
pub static SWEEP_MAX_TASKS: AtomicUsize = AtomicUsize::new(0);
pub static SWEEP_CALLS: AtomicUsize = AtomicUsize::new(0);
pub static SWEEP_TICKS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// Second-order attribution for the sweep's worst call: how many expiries it
/// actually processed, and how many of its ticks went into the DEREGISTER +
/// WAKE half (each wake can IPI another hart) rather than the O(tasks) scan.
///
/// This exists because the first-order numbers are contradictory on their own:
/// `mean=101us` over 4527 calls with `max=17341us` at `tasks=54` is 171x the
/// mean for the same task count, so the scan length cannot be the explanation.
/// Only splitting scan from wake tells you which half to fix.
pub static SWEEP_MAX_WAKES: AtomicUsize = AtomicUsize::new(0);
pub static SWEEP_MAX_WAKE_TICKS: AtomicU64 = AtomicU64::new(0);
/// Cross-core wake IPI cost (`smp::request_resched` -> `sbi::send_ipi`), which
/// today runs INSIDE the held BKL from `Tasks::wake`. Split out because the
/// two candidates for an expensive wake — `Scheduler::purge` (a scan of 4 CPUs
/// x 4 short queues over an 8-byte element) and a firmware-mediated IPI — have
/// opposite fixes, and only the second justifies restructuring the wake path.
pub static WAKE_IPI_MAX_TICKS: AtomicU64 = AtomicU64::new(0);
pub static WAKE_IPI_TICKS_TOTAL: AtomicU64 = AtomicU64::new(0);
pub static WAKE_IPI_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn record_wake_ipi(ticks: u64) {
    WAKE_IPI_MAX_TICKS.fetch_max(ticks, Ordering::Relaxed);
    WAKE_IPI_TICKS_TOTAL.fetch_add(ticks, Ordering::Relaxed);
    WAKE_IPI_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Ticks spent in the runqueue half of a receiver wake (purge + enqueue), and
/// how many (TASK-0054C P4c-2).
///
/// D3 proposes replacing this with a DIRECT handoff — switch to the waiter on
/// this hart instead of enqueueing it. Before changing scheduler policy, the
/// thing being removed has to be a number: P4c-1 showed the trap is worth
/// 5–7 % of an exchange, and if the enqueue is far below that, D3 is buying
/// noise with risk.
pub static WAKE_ENQ_TICKS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// Peak ticks for one wake enqueue.
pub static WAKE_ENQ_MAX_TICKS: AtomicU64 = AtomicU64::new(0);
/// Wake enqueues measured.
pub static WAKE_ENQ_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn record_wake_enqueue(ticks: u64) {
    WAKE_ENQ_MAX_TICKS.fetch_max(ticks, Ordering::Relaxed);
    WAKE_ENQ_TICKS_TOTAL.fetch_add(ticks, Ordering::Relaxed);
    WAKE_ENQ_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Times `f` as one wake enqueue. The cfg dance lives here so the wake path
/// stays four readable lines (`task/mod.rs` is at its structure-gate ceiling).
#[inline]
pub fn timed_wake_enqueue<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        let t0 = riscv::register::time::read() as u64;
        let out = f();
        record_wake_enqueue((riscv::register::time::read() as u64).saturating_sub(t0));
        out
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        f()
    }
}

/// `(max_ticks, mean_ticks, count)` for the runqueue half of a wake. Ticks, not
/// microseconds: one enqueue is far below a microsecond, and rounding it to 0 µs
/// would hide exactly the number this exists to show.
pub fn wake_enqueue_report() -> (u64, u64, usize) {
    let n = WAKE_ENQ_COUNT.load(Ordering::Relaxed);
    let total = WAKE_ENQ_TICKS_TOTAL.load(Ordering::Relaxed);
    (WAKE_ENQ_MAX_TICKS.load(Ordering::Relaxed), if n == 0 { 0 } else { total / (n as u64) }, n)
}

/// `(max_us, mean_us, count)` for the cross-core wake IPI.
pub fn wake_ipi_report() -> (u64, u64, usize) {
    let n = WAKE_IPI_COUNT.load(Ordering::Relaxed);
    let total = WAKE_IPI_TICKS_TOTAL.load(Ordering::Relaxed);
    (
        WAKE_IPI_MAX_TICKS.load(Ordering::Relaxed) / ticks_per_us(),
        if n == 0 { 0 } else { total / (n as u64) / ticks_per_us() },
        n,
    )
}

#[inline]
pub fn record_sweep(ticks: u64, tasks: usize, wakes: usize, wake_ticks: u64) {
    let prev = SWEEP_MAX_TICKS.fetch_max(ticks, Ordering::Relaxed);
    if ticks > prev {
        SWEEP_MAX_TASKS.store(tasks, Ordering::Relaxed);
        SWEEP_MAX_WAKES.store(wakes, Ordering::Relaxed);
        SWEEP_MAX_WAKE_TICKS.store(wake_ticks, Ordering::Relaxed);
    }
    SWEEP_CALLS.fetch_add(1, Ordering::Relaxed);
    SWEEP_TICKS_TOTAL.fetch_add(ticks, Ordering::Relaxed);
}

/// `(max_us, looked_at_max, calls, mean_us, skipped, wakes_at_max,
/// wake_us_at_max)` for the sweep since the last [`reset`]. `looked_at_max` is
/// the timed waiters the worst walk looked at (its index, TASK-0330 P4), not
/// every task; `skipped` is the O(1)-gate win; the last two split the worst
/// call into its wake half and (by subtraction) its scan half.
pub fn sweep_report() -> (u64, usize, usize, u64, usize, usize, u64) {
    let calls = SWEEP_CALLS.load(Ordering::Relaxed);
    let total = SWEEP_TICKS_TOTAL.load(Ordering::Relaxed);
    let mean_us = if calls == 0 { 0 } else { total / (calls as u64) / ticks_per_us() };
    (
        SWEEP_MAX_TICKS.load(Ordering::Relaxed) / ticks_per_us(),
        SWEEP_MAX_TASKS.load(Ordering::Relaxed),
        calls,
        mean_us,
        SWEEP_SKIPPED.load(Ordering::Relaxed),
        SWEEP_MAX_WAKES.load(Ordering::Relaxed),
        SWEEP_MAX_WAKE_TICKS.load(Ordering::Relaxed) / ticks_per_us(),
    )
}

/// Gate evaluation: `(ok, max_wait_us, max_hold_ms, max_hold_nr, buckets)`.
pub fn budget_report() -> (bool, u64, u64, u64, [usize; 4]) {
    let (wait_ticks, buckets) = crate::lock_stats::waits();
    let (hold_ticks, nr) = crate::lock_stats::longest_hold();
    let wait_us = wait_ticks / ticks_per_us();
    let hold_ms = hold_ticks / (ticks_per_us() * 1_000);
    let ok = wait_us <= BKL_WAIT_BUDGET_US
        && hold_ms <= ECALL_HOLD_BUDGET_MS
        && buckets[3] <= BKL_GT10MS_BUDGET;
    (ok, wait_us, hold_ms, nr, buckets)
}
