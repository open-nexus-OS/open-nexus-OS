// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a hart without a task (TASK-0363 P4/P8, TASK-0330 P4): what is due on it and its
//! delivery without the kernel lock (the walk, the timer caps, the lines; the boot hart's
//! heartbeat and the witness's sample), the boot hart's own looks (`watch`, the task facade),
//! how it sleeps — its timer at its own next deadline or the safety net, never the last
//! task's preemption tick, never another hart's deadline — and the timer interrupt that wakes it
//! in the kernel, counted (`KINIT: idle timer wakes`). The loop around it is `cpu_main`.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the arm decision `deadline_rule::sleep_arm` (host); `SELFTEST: wait deadline
//!   ok`, `KINIT: idle timer wakes` (QEMU, board)
//! INVARIANTS: the timer is written with this hart's interrupts masked; writing it never drops a
//!   deadline that is due (`sleep_arm` arms "now" then); a wake hint set before WFI skips it; the
//!   delivery runs with interrupts masked and is followed by another look, never by a sleep; no
//!   ranked lock is held into the sleep; the heartbeat and the witness's sample are atomics.
//! ADR: docs/adr/0052-per-hart-earliest-deadline-timer-and-affinity-respecting-steal.md,
//!   docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::types::CpuId;

/// The boot hart's idle delivery runs at least this often even when nothing is due — a safety
/// net (the liveness witness samples, a line nobody stashed is drained); what it serves wakes it
/// as an event (a deadline, a timer cap, a stashed line, memory pressure).
const HEARTBEAT_NS: u64 = crate::trap::IDLE_SAFETY_NS;

/// When the boot hart last ran its idle delivery (ns).
static LAST_DELIVERY_NS: AtomicU64 = AtomicU64::new(0);

/// When the boot hart's delivery last asked for the liveness witness (ns): at most once per
/// heartbeat interval.
static LAST_WITNESS_NS: AtomicU64 = AtomicU64::new(0);

/// The boot hart's delivery saw what the liveness witness needs a look at: the runtime up and
/// every other online hart idle. The boot hart's next turn before a sleep takes it ([`watch`]).
static WITNESS_DUE: AtomicBool = AtomicBool::new(false);

/// The boot hart runs its idle delivery at `now`.
fn note_delivery(now: u64) {
    LAST_DELIVERY_NS.store(now, Ordering::Relaxed);
}

/// The liveness witness's sample, atomics only (ADR-0062): the witness counts the blocked tasks
/// in the task table, so it runs in `watch`, not here — asked for here only when it could
/// report (the runtime up, every other online hart idle), at most once per heartbeat interval.
fn sample_witness(cpu: CpuId, now: u64) {
    let others_idle =
        crate::smp::cpu_online().without(crate::smp::cpu_idle().with(cpu.as_index())).is_empty();
    if crate::smp::runtime_ready()
        && others_idle
        && now.saturating_sub(LAST_WITNESS_NS.load(Ordering::Relaxed)) >= HEARTBEAT_NS
    {
        LAST_WITNESS_NS.store(now, Ordering::Relaxed);
        WITNESS_DUE.store(true, Ordering::Relaxed);
    }
}

/// The monotonic clock, read without the kernel lock (the platform timer is stateless).
pub(crate) fn now_ns() -> u64 {
    use crate::hal::Timer as _;
    crate::hal::platform::PlatformTimer.now()
}

/// Whether a blocked task's deadline or a timer cap is reached at `now` (both gates are lower
/// bounds: one too low costs a locked look, never a lost expiry).
pub(crate) fn timed_due(now: u64) -> bool {
    now >= crate::trap::own_deadlines::blocked_gate() || now >= crate::timer::next_cap_ns()
}

/// Whether this hart's idle path has something to deliver — read without any lock (TASK-0363
/// P6): a deadline or a timer cap reached, or a line stashed; on the boot hart also the
/// heartbeat. All of it is delivered without the kernel lock (`deliver`).
pub(crate) fn deliver_due(cpu: CpuId) -> bool {
    let now = now_ns();
    timed_due(now)
        || crate::irq::has_stash(cpu)
        || (cpu.is_boot()
            && now.saturating_sub(LAST_DELIVERY_NS.load(Ordering::Relaxed)) >= HEARTBEAT_NS)
}

/// Delivers what is due on this hart without the kernel lock (TASK-0330 P4, ADR-0102): the
/// deadline walk, the fired timer caps and the device lines, interrupts masked throughout
/// (`trap::deliver_idle`); on the boot hart also the heartbeat and the witness's sample.
/// `true`: it delivered something — a task woke, a cap fired, a line went to its driver — and
/// the caller looks again before it sleeps, since a task woken here sent no IPI. `false`: the
/// gates are global lower bounds, and what they named was another hart's or already served;
/// the caller sleeps on its own floor instead of looking again (`dry=` in `KINIT: idle
/// delivery`).
pub(crate) fn deliver(cpu: CpuId) -> bool {
    let now = now_ns();
    let due = timed_due(now);
    if cpu.is_boot() {
        note_delivery(now);
        sample_witness(cpu, now);
    }
    let delivered = crate::trap::deliver_idle().unwrap_or(0);
    note_walk(cpu, due, delivered);
    crate::lock_share::record_delivery(delivered == 0);
    delivered > 0
}

/// The boot hart's own looks before it sleeps, with no kernel lock (TASK-0330 P10) — each reads
/// the records one at a time, by `try_lock` or one short hold. The primary liveness watchdog
/// (~10 ms): a stall names the blocked task set — who is parked on which endpoint, waitset or
/// fence — before it panics, so a fleet collapse leaves a labeled snapshot instead of a bare
/// "no progress". And the liveness witness (TASK-0324 P5-a, ADR-0062) when the delivery's
/// sample asked for it: the watchdog measures the progress epoch, which every trap bumps, so
/// it cannot tell a wedged fleet from one that waits quietly; the witness names the wedge — no
/// task dispatched since the last sample, every online hart idle, at least one task blocked.
pub(crate) fn watch(cpu: CpuId) {
    if !cpu.is_boot() {
        return;
    }
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        let tasks = crate::task::TaskTable::facade();
        if crate::liveness::is_stalled(crate::trap::default_tick_cycles() * 3) {
            crate::liveness::dump_snapshot(&tasks, now_ns());
            panic!("watchdog: no progress");
        }
        if WITNESS_DUE.swap(false, Ordering::Relaxed) {
            crate::liveness::quiet_stall_witness(cpu, &tasks, now_ns());
        }
    }
}

/// A walk of the idle path woke `woke` tasks while a deadline read as due: none is a dry look
/// (a gate left low by a wait an event ended), counted with the empty timer wakes.
fn note_walk(cpu: CpuId, due: bool, woke: usize) {
    if due && woke == 0 {
        crate::smp::record_idle_dry(cpu);
    }
}

/// Sleeps until an interrupt: mask, arm the timer, WFI unless a wake hint arrived, unmask.
/// The hint (not RESCHED_PENDING, which the S_SOFT ack path consumes) closes the lost-wakeup
/// window: `request_resched` sets it before the IPI, the external-interrupt trap when it stashed a
/// line, and only this loop consumes it; a pending-but-masked interrupt still wakes WFI. Marked
/// idle, a shootdown skips this hart and it flushes before its next dispatch.
///
/// The timer holds what this hart waits for (TASK-0363 P4/P8): its own next deadline — of a task
/// that blocked on it, of a timer cap armed on it — else the safety net; the boot hart's net is
/// its heartbeat. Another hart's deadline is that hart's: a backstop here woke two harts for one
/// deadline, the second for nothing.
pub(crate) fn sleep(cpu: CpuId) {
    // RFC-0102: no ranked lock is held across `wfi`.
    assert!(crate::sync::ranked::holds_none(), "ranked lock held into an idle sleep");
    crate::smp::mark_cpu_idle(cpu, true);
    // SAFETY: SIE toggling around wfi; interrupts are handled right after set_sie re-enables them.
    unsafe {
        riscv::register::sie::set_ssoft();
        riscv::register::sie::set_stimer();
        riscv::register::sie::set_sext();
        riscv::register::sstatus::clear_sie();
        let now = now_ns();
        let mut net = now.saturating_add(crate::trap::IDLE_SAFETY_NS);
        if cpu.is_boot() {
            net = net.min(LAST_DELIVERY_NS.load(Ordering::Relaxed).saturating_add(HEARTBEAT_NS));
        }
        let own = crate::trap::own_floor_ns();
        crate::trap::idle_arm(now, own, crate::deadline_rule::sleep_arm(now, own, net));
        if !crate::smp::take_wake_hint(cpu) {
            core::arch::asm!("wfi", options(nomem, nostack, preserves_flags));
            // The hart's busy share (TASK-0363 P5: `KINIT: hart busy`).
            crate::smp::record_idle_sleep(cpu, now_ns().saturating_sub(now));
        }
        riscv::register::sstatus::set_sie();
    }
    crate::smp::mark_cpu_idle(cpu, false);
}

/// The timer interrupted this hart in the kernel (idle): no tick (TASK-0363 P4) — its pending
/// deadline, else the safety net, is re-armed; the idle loop delivers what is due. Counted:
/// `empty` when nothing was due, a stale one when its armed deadline had passed.
#[cfg(feature = "timer_irq")]
pub(crate) fn on_timer() {
    let now = now_ns();
    let empty = !timed_due(now);
    let armed = crate::trap::armed_deadline_ns();
    let stale = armed != 0 && armed <= now;
    let net = now.saturating_add(crate::trap::IDLE_SAFETY_NS);
    crate::smp::record_idle_timer(crate::smp::cpu_current_id(), now, empty, stale, net);
    crate::trap::timer_arm(crate::hal::platform::ns_to_ticks(crate::trap::IDLE_SAFETY_NS));
}
