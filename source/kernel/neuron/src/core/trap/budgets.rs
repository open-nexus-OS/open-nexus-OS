// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the kernel's latency instruments that are no lock class's own: a syscall that ran
//! long names itself (`KINIT: long call`), a ranked lock that stalls names its holder
//! (`KINIT: lock stall`, counted for the window's line), and the attribution of the deadline
//! walk, the wake's enqueue and the cross-hart wake IPI. What a lock may cost is judged per
//! class (`sync::lock_budget`, `KSELFTEST: lock budgets`); there is no kernel lock to budget
//! (TASK-0330 P10). `reset` begins a window for every windowed instrument at once.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the lines on every QEMU lane's console; the window rule and the units on the
//!   host in the instruments' own modules (`sched::ready_stats`, `sync::class_stats`)
//! ADR: docs/adr/0046-deterministic-parallel-compute-workpool.md

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Timer ticks per µs, from the tree's timebase (10 on QEMU virt, 24 on the board).
pub fn ticks_per_us() -> u64 {
    crate::hal::platform::ticks_per_us()
}

/// When a stall was last named (timer ticks) and how many lines this boot has spent on stalls.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
static STALL_NAMED_AT: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
static STALL_LINES: AtomicUsize = AtomicUsize::new(0);

/// Stalls of a ranked lock since boot, one per 50 ms.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub static RANKED_STALLS: AtomicUsize = AtomicUsize::new(0);

/// The ranked locks' stall line (TASK-0330 P10): a hart that has waited since `t0` for 50 ms for
/// the lock at `at` names its class, who took it last and what for, and every hart's activity
/// tag (`smp::tlb`: what the holder waits for or the stage it stands in; what the others do),
/// once per 50 ms whoever waits. 24 lines a boot; the first eight CPUs' tags.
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

/// A syscall that ran above 10 ms names itself (the first twelve): it held its hart that
/// long with interrupts off, whatever locks it took meanwhile (those are judged per class).
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub fn note_long_call(t0: u64, nr: usize) {
    static LOGGED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let ran = (riscv::register::time::read() as u64).saturating_sub(t0);
    if ran > crate::hal::platform::ns_to_ticks(10_000_000)
        && LOGGED.fetch_add(1, Ordering::Relaxed) < 12
    {
        log_info!(
            target: "smp",
            "KINIT: long call {}us cpu{} nr={}",
            ran / ticks_per_us(),
            crate::smp::cpu_current_id().as_index(),
            nr
        );
    }
}

/// Two-window measurement (the boot bring-up burst is DENSE by design — 24
/// services exec in ~2s; soft-realtime matters for the state AFTER it).
/// `reset()` is invoked by the selftest once bring-up completes; the boot-end
/// lines then show the steady-state window (the ladder itself is a
/// representative load: IPC storms, exec children, compute jobs). `now` is the
/// tick the new window begins at.
pub fn reset(now: u64) {
    crate::lock_share::reset(now);
    crate::ready_stats::reset(now);
    crate::task_tally::YIELDS.reset();
    crate::task_tally::WAKES.reset();
    SWEEP_MAX_TICKS.store(0, Ordering::Relaxed);
    SWEEP_MAX_TASKS.store(0, Ordering::Relaxed);
    SWEEP_CALLS.store(0, Ordering::Relaxed);
    SWEEP_TICKS_TOTAL.store(0, Ordering::Relaxed);
    SWEEP_SKIPPED.store(0, Ordering::Relaxed);
    SWEEP_BUSY.store(0, Ordering::Relaxed);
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

/// Deadline-sweep attribution (`syscall::api::expire_deadlines`): the one body shared by
/// `yield`, a blocking receive and a waitset's wait, and by the tick. Diagnostic only — it
/// answers "is a long call the walk over the timed waiters, or something else in the
/// syscall?" before anyone optimises the wrong half.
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
/// Cross-core wake IPI cost (`smp::request_resched` -> `sbi::send_ipi`), paid by
/// the waker inside its syscall. Split out because the two candidates for an expensive wake — `Scheduler::purge` (a scan of 4 CPUs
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
