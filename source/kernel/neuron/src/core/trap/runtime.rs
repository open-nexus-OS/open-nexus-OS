// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Trap runtime state split out of the former single-file trap.rs: the trap domain's
//! syscall table (`install_runtime`), SBI timer utilities (timer_arm, default_tick_cycles),
//! trap-vector install, and a hart's own wakeup: its armed deadline's shadow, its own floor and
//! the re-arm after a delivery (the delivery itself is `timer_events`). There is no kernel lock
//! (TASK-0330 P10): the objects a trap works on are named in `ipc_entry` and guard themselves.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: neuron host tests + QEMU marker gates (just test-os / ci-os-smp)
//! ADR: docs/adr/0016-kernel-libs-architecture.md

use super::*;

/// Identifier selecting a trap domain (e.g. syscall table) for a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TrapDomainId(pub(crate) usize);

/// The syscall table of the one trap domain: `kmain`'s, for the kernel's whole life.
struct TrapRuntime {
    syscalls: NonNull<SyscallTable>,
}
// SAFETY: the table is written before it is installed and only read after; `kmain` never
// drops it.
unsafe impl Send for TrapRuntime {}
// SAFETY: as above.
unsafe impl Sync for TrapRuntime {}

// Written once by the boot hart, read by every hart on every idle turn and every syscall that
// runs through the table — a word to load, not a lock to take.
static TRAP_RUNTIME: spin::Once<TrapRuntime> = spin::Once::new();

/// Installs the trap runtime: names the objects a trap works on (`ipc_entry`) and the syscall
/// table of the one trap domain. Once, on the boot hart, before any other hart is started.
#[allow(clippy::too_many_arguments)]
pub fn install_runtime(
    router: &ipc::Router,
    spaces: &AddressSpaceManager,
    timer: &'static dyn Timer,
    hart_timers: &crate::timer::HartTimers,
    waitsets: &crate::waitset::WaitsetTable,
    fences: &crate::fence::FenceTable,
    syscalls: &SyscallTable,
) -> TrapDomainId {
    if !crate::smp::cpu_current_id().is_boot() {
        panic!("trap runtime install must run on boot hart");
    }
    super::install_entries(router, waitsets, fences, timer, spaces, hart_timers);
    TRAP_RUNTIME.call_once(|| TrapRuntime { syscalls: NonNull::from(syscalls) });
    TrapDomainId::default()
}

pub(crate) fn runtime_installed() -> bool {
    TRAP_RUNTIME.is_completed()
}

/// The syscall table of trap domain `id` (there is one domain); `None` before
/// `install_runtime`.
pub(super) fn runtime_domain(id: TrapDomainId) -> Option<NonNull<SyscallTable>> {
    let _ = id;
    TRAP_RUNTIME.get().map(|runtime| runtime.syscalls)
}

// ——— SBI timer utilities ———

/// Default tick in cycles (10 ms for 10 MHz mtimer on QEMU virt).
#[cfg_attr(not(all(target_arch = "riscv64", target_os = "none")), allow(dead_code))]
/// The preemption tick in timer ticks: 10 ms of the tree's timebase (RFC-0098 C3;
/// was the literal `100_000` cycles — 10 ms only at 10 MHz).
pub fn default_tick_cycles() -> u64 {
    crate::hal::platform::default_tick_cycles()
}

/// TASK-0363 P4: an idle hart's timer when nothing is armed — no periodic tick, a safety net
/// (two wakes a second) for a wake nobody sent; the boot hart's idle heartbeat alike.
pub const IDLE_SAFETY_NS: u64 = 500_000_000;

/// Arm the preemption tick for `now + delta_cycles` — unless a deadline armed through
/// [`arm_wakeup`] is still pending and earlier: the compare register is one per hart, and the
/// tick written over it pushed that deadline out to the tick (ADR-0052 earliest-wins; a 5 ms fence
/// or timer-cap deadline ended at ~10.4 ms, `SELFTEST: wait deadline`, TASK-0363 P7), while the
/// shadow still read "armed", so a later `arm_wakeup` of the same deadline was a no-op.
#[inline]
#[allow(dead_code)]
#[cfg(all(target_arch = "riscv64", target_os = "none", feature = "timer_irq"))]
pub fn timer_arm(delta_cycles: u64) {
    use core::sync::atomic::Ordering;
    let now = riscv::register::time::read() as u64;
    // TASK-0363 P3: the running holder's budget ends before the tick — the timer fires there.
    let tick = now.wrapping_add(delta_cycles).min(budget_end_ticks(now).unwrap_or(u64::MAX));
    let armed = armed_slot().load(Ordering::Relaxed);
    let pending = (armed != 0).then(|| crate::hal::platform::ns_to_ticks(armed));
    let at = pending.filter(|&d| d > now && d < tick).unwrap_or(tick);
    let before = crate::smp::tlb::swap_activity(crate::smp::tlb::ACT_TIMER_ARM, 0);
    crate::hal::platform::arm_timer_ticks(at);
    crate::smp::tlb::restore_activity(before);
}

/// The preemption tick of a dispatch — user code runs next (TASK-0330 P4): [`timer_arm`]'s
/// tick, never later than this hart's own pending deadlines, `now` for one already due
/// (`deadline_rule::dispatch_arm`). The caller masks this hart's interrupts up to the user code:
/// a due deadline fires there, where the timer handler delivers it — not in the scheduler loop,
/// whose handler only re-arms its net (`idle::on_timer`).
#[cfg(all(target_arch = "riscv64", target_os = "none", feature = "timer_irq"))]
pub fn dispatch_tick_arm(delta_cycles: u64) {
    use core::sync::atomic::Ordering;
    let now = riscv::register::time::read() as u64;
    let tick = now.wrapping_add(delta_cycles).min(budget_end_ticks(now).unwrap_or(u64::MAX));
    let armed = armed_slot().load(Ordering::Relaxed);
    let pending = (armed != 0).then(|| crate::hal::platform::ns_to_ticks(armed));
    let tick = pending.filter(|&d| d > now && d < tick).unwrap_or(tick);
    // Without waiting for a walk: a dispatch's arm runs under a thread hold
    // (`sched::reserve::runs` inside a wake or a block's commit), and a walk that waits for
    // that thread would never let a waiting read end. A walk running reads as "due now".
    let own = match own_floor_ns_now() {
        None => now,
        Some(u64::MAX) => u64::MAX,
        Some(ns) => crate::hal::platform::ns_to_ticks(ns),
    };
    let at = crate::deadline_rule::dispatch_arm(now, tick, own);
    let before = crate::smp::tlb::swap_activity(crate::smp::tlb::ACT_TIMER_ARM, 0);
    crate::hal::platform::arm_timer_ticks(at);
    crate::smp::tlb::restore_activity(before);
}

/// When the reservation this hart runs spends its budget, in timer ticks — if it is still
/// ahead of `now` (TASK-0363 P3, `sched::reserve`).
#[cfg(all(target_arch = "riscv64", target_os = "none", feature = "timer_irq"))]
fn budget_end_ticks(now: u64) -> Option<u64> {
    let cpu = crate::smp::cpu_current_id().as_index();
    crate::sched::reserve::budget_end_ns(cpu)
        .map(crate::hal::platform::ns_to_ticks)
        .filter(|&end| end > now)
}

#[allow(dead_code)]
#[cfg(not(all(target_arch = "riscv64", target_os = "none", feature = "timer_irq")))]
pub fn timer_arm(_delta_cycles: u64) {}

/// TASK-0363 P4/P8: this hart goes to sleep with its timer at `arm` (`deadline_rule::sleep_arm`
/// over its own floor `own` and its net) — never the preemption tick of the task it last ran
/// (that tick fired into the idle loop once per run burst: board, up to 169 a hart in 10 s),
/// never another hart's deadline. The shadow becomes the own floor (none when it is not ahead),
/// so a later [`arm_wakeup`] of a later deadline keeps it and the tick honours it; the net is
/// never the shadow. Caller: the idle loop with this hart's interrupts masked (nothing interleaves
/// with its own slot).
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub fn idle_arm(now_ns: u64, own: u64, arm: crate::deadline_rule::SleepArm) {
    let shadow = if own > now_ns && own != u64::MAX { own } else { 0 };
    armed_slot().store(shadow, core::sync::atomic::Ordering::Relaxed);
    crate::smp::note_idle_net(crate::smp::cpu_current_id(), if arm.net { arm.at } else { 0 });
    crate::hal::platform::arm_timer_ticks(crate::hal::platform::ns_to_ticks(arm.at));
}

/// Install trap vector; call once during early boot on the boot hart
/// (before enabling SIE). Prepares the boot hart's HartLocal block first.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub unsafe fn install_trap_vector() {
    let boot = crate::types::CpuId::BOOT;
    crate::smp::hart_local_prepare(boot, crate::smp::linker_boot_stack_top());
    unsafe { install_trap_vector_for(boot) };
}

/// Install this hart's trap vector against its prepared HartLocal block:
/// adopts `tp`, points `sscratch` at the block, and writes `stvec`.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub unsafe fn install_trap_vector_for(cpu: crate::types::CpuId) {
    crate::smp::hart_local_adopt(cpu);
    // SAFETY: must be called early and exactly once per hart; SSCRATCH becomes well-defined.
    unsafe {
        riscv::register::sscratch::write(crate::smp::hart_local_sscratch_value(cpu));
        riscv::register::stvec::write(
            __trap_vector as *const () as usize,
            riscv::register::mtvec::TrapMode::Direct,
        );
    }
    // ADR-0079: user mode starts without cache maintenance; a process holding a
    // non-coherent device's capability gets it at its first `cbo` (trap/cache_right.rs).
    crate::hal::platform::apply_user_cache_maintenance(false);
    // RFC-0119: the kernel of this hart runs with the floating-point unit off.
    super::fp::hart_starts();
}

#[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
pub unsafe fn install_trap_vector() {}

/// Enable supervisor timer interrupts after arming the first timer.
/// Gated behind `timer_irq` feature to avoid dead_code in default builds.
#[allow(dead_code)]
#[cfg(all(target_arch = "riscv64", target_os = "none", feature = "timer_irq"))]
pub unsafe fn enable_timer_interrupts() {
    use riscv::register::{sie, sstatus};
    // SAFETY: requires trap vector installed and first timer armed.
    unsafe {
        sie::set_stimer();
        sstatus::set_sie();
    }
}

// No non-OS stub; avoid dead_code in host builds

/// Disable supervisor timer interrupts.
/// Gated behind `timer_irq` feature to avoid dead_code in default builds.
#[cfg_attr(not(test), inline)]
#[allow(dead_code)]
#[cfg(all(target_arch = "riscv64", target_os = "none", feature = "timer_irq"))]
pub unsafe fn disable_timer_interrupts() {
    use riscv::register::{sie, sstatus};
    // SAFETY: caller must ensure trap vector is installed and interrupts are masked appropriately elsewhere when needed.
    unsafe {
        sstatus::clear_sie();
        sie::clear_stimer();
    }
}

// Intentionally no non-OS stub to avoid dead_code in host builds

// ——— Earliest-deadline timer arming (ADR-0052) ———

/// Per-hart shadow of the armed wakeup deadline (ns; 0 = nothing armed). One
/// compare register per hart, many arming paths — the shadow lets `arm_wakeup`
/// keep the EARLIEST pending deadline armed instead of letting the last caller
/// win (windowd's 8.33ms pacer slipping to the 10ms fallback tick — the SMP
/// frame-jitter class measured by the Stage-0 slip histogram). Written only by
/// the owning hart; Relaxed is sufficient.
static ARMED_DEADLINE_NS: crate::sync::hart_table::HartTable<core::sync::atomic::AtomicU64> =
    crate::sync::hart_table::HartTable::new(core::sync::atomic::AtomicU64::new(0));

/// Sizes the deadline shadows for a machine of `harts` CPUs (`smp::size_for_machine`).
pub fn size_hart_deadlines(harts: usize) -> Result<(), crate::sync::hart_table::SizeError> {
    ARMED_DEADLINE_NS.size(harts, || core::sync::atomic::AtomicU64::new(0))
}

fn armed_slot() -> &'static core::sync::atomic::AtomicU64 {
    let cpu = crate::smp::cpu_current_id().as_index();
    ARMED_DEADLINE_NS.get(cpu).unwrap_or(ARMED_DEADLINE_NS.boot())
}

/// This hart's armed wakeup deadline (ns; 0 = none) — evidence for the idle timer count.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub(crate) fn armed_deadline_ns() -> u64 {
    armed_slot().load(core::sync::atomic::Ordering::Relaxed)
}

/// Arm this hart's wakeup for `deadline_ns` (0: none, never arms), keeping the earliest pending
/// deadline (ADR-0052): the compare register is one per hart, and a later arm is spared, not a
/// clobber. The decision is `deadline_rule::wakeup_arm`: a pending shadow at or before the
/// deadline spares the write (an elapsed one covers nothing — an S-mode timer trap leaves it);
/// a write is never later than the deadline, the preemption bound or this hart's own floor,
/// whatever the shadow says. The floor is read without waiting for a walk — a caller may hold a
/// ranked lock — and a walk running reads as "due now": the timer fires and its handler looks.
pub(crate) fn arm_wakeup(timer: &dyn Timer, deadline_ns: u64) {
    use core::sync::atomic::Ordering;
    if deadline_ns == 0 {
        return;
    }
    let slot = armed_slot();
    let (now, shadow) = (timer.now(), slot.load(Ordering::Relaxed));
    // The spared arm reads no floor: the common case of a hart with an earlier deadline armed.
    if crate::deadline_rule::shadow_spares(now, deadline_ns, shadow) {
        return;
    }
    let (tick, own) = (preempt_bound_ns(now), own_floor_ns_now().unwrap_or(now));
    if let Some(arm) = crate::deadline_rule::wakeup_arm(now, deadline_ns, tick, shadow, own) {
        slot.store(arm.shadow, Ordering::Relaxed);
        timer.set_wakeup(arm.at);
    }
}

/// The latest the compare register may stand while user code runs, from `now` (ns): the
/// preemption tick (TASK-0363 P8: a 1 s arm left a user task unpreempted and an interactive
/// peer waiting up to 25 ms), and the running holder's budget end (TASK-0363 P3,
/// `sched::reserve`). An idle hart rewrites its timer before it sleeps.
fn preempt_bound_ns(now: u64) -> u64 {
    let tick = now.saturating_add(crate::hal::platform::PREEMPT_TICK_NS);
    crate::sched::reserve::budget_end_ns(crate::smp::cpu_current_id().as_index())
        .filter(|&end| end > now)
        .map_or(tick, |end| tick.min(end))
}

/// Deterministic KSELFTEST probe for the ADR-0052 earliest-wins contract:
/// base arm programs, a LATER arm is a no-op, an EARLIER arm re-arms. Runs
/// against the real timer — the probe deadlines are short/far enough that the
/// extra IRQs they arm are absorbed by the normal expiry path, and the shadow
/// is left cleared so the next arm/re-arm starts fresh.
pub(crate) fn selftest_edt_probe(timer: &dyn Timer) -> bool {
    use core::sync::atomic::Ordering;
    let slot = armed_slot();
    slot.store(0, Ordering::Relaxed);
    let now = timer.now();
    let base = now.saturating_add(100_000_000);
    arm_wakeup(timer, base);
    let after_base = slot.load(Ordering::Relaxed);
    arm_wakeup(timer, base.saturating_add(50_000_000));
    let after_later = slot.load(Ordering::Relaxed);
    let earlier = now.saturating_add(10_000_000);
    arm_wakeup(timer, earlier);
    let after_earlier = slot.load(Ordering::Relaxed);
    slot.store(0, Ordering::Relaxed);
    after_base == base && after_later == base && after_earlier == earlier
}

/// This hart's own deadlines start here (TASK-0363 P8): its own floor (`own_deadlines`) held
/// against the global gates — both are lower bounds of its pending deadlines, so the larger is
/// one too, and it is never due while nothing is due globally (an own floor left low by a
/// cancelled wait cannot keep a hart waking at once).
pub(crate) fn own_floor_ns() -> u64 {
    let global = super::own_deadlines::blocked_gate().min(crate::timer::next_cap_ns());
    super::own_deadlines::floor(crate::smp::cpu_current_id().as_index()).max(global)
}

/// [`own_floor_ns`] without waiting for a walk (TASK-0330 P4): `None` while one runs.
pub(crate) fn own_floor_ns_now() -> Option<u64> {
    let global = super::own_deadlines::blocked_gate_now()?.min(crate::timer::next_cap_ns());
    let own = super::own_deadlines::floor_now(crate::smp::cpu_current_id().as_index())?;
    Some(own.max(global))
}

/// After a delivery (`timer_events`) whose clock read `now`: this hart's armed deadline was
/// consumed (timer IRQ) or is being re-evaluated (idle loop), and it re-arms to its OWN floor,
/// timer caps and blocked tasks alike (TASK-0363 P8: never another hart's deadline, which woke
/// two harts, the second for nothing). The decision is `deadline_rule::rearm`: the preemption
/// bound, never later than the floor, `now` for a floor already due — the next trap looks
/// again; the shadow names the floor while it is pending. The read waits out a walk (the
/// caller holds no ranked lock); a hart that sleeps next rewrites all of it (`idle_arm`).
pub(super) fn rearm_own(timer: &dyn Timer, now: u64) {
    let arm = crate::deadline_rule::rearm(now, preempt_bound_ns(now), own_floor_ns());
    armed_slot().store(arm.shadow, core::sync::atomic::Ordering::Relaxed);
    timer.set_wakeup(arm.at);
}
