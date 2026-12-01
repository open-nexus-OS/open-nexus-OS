// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Trap runtime state split out of the former single-file trap.rs: TRAP_RUNTIME slot +
//! KernelHandles, the kernel big lock (BKL) with the KernelGuard RAII accessor (A2 lock model),
//! install_runtime/trap-domain plumbing, SBI timer utilities (timer_arm, default_tick_cycles),
//! trap-vector install, and a hart's own wakeup: its armed deadline's shadow, its own floor and
//! the re-arm after a delivery (the delivery itself is `timer_events`).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: neuron host tests + QEMU marker gates (just test-os / ci-os-smp)
//! ADR: docs/adr/0016-kernel-libs-architecture.md

use super::*;
use crate::sync::cache_line::CacheLine;

/// Identifier selecting a trap domain (e.g. syscall table) for a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TrapDomainId(pub(crate) usize);

#[derive(Clone, Copy)]
pub(super) struct KernelHandles {
    pub(super) scheduler: NonNull<Scheduler>,
    pub(super) tasks: NonNull<task::TaskTable>,
    pub(super) router: NonNull<ipc::Router>,
    pub(super) spaces: NonNull<AddressSpaceManager>,
    pub(super) timer: *const dyn Timer,
    pub(super) hart_timers: NonNull<crate::timer::HartTimers>,
    pub(super) waitsets: NonNull<crate::waitset::WaitsetTable>,
    pub(super) fences: NonNull<crate::fence::FenceTable>,
}
// SAFETY (A2 lock model): these raw handles point at 'static kernel state.
// Every MUTABLE materialization goes through `KernelGuard`, which holds the
// KERNEL_LOCK (IRQ-safe BKL) for the full borrow duration; the only lock-free
// readers are the best-effort fault diagnostics on the way to panic
// (`runtime_kernel_handles_diagnostic`). The historic "interrupted U-mode ⇒
// unique borrow" argument is no longer load-bearing.
unsafe impl Send for KernelHandles {}
unsafe impl Sync for KernelHandles {}
static_assertions::assert_impl_all!(KernelHandles: Send, Sync);

struct TrapRuntime {
    kernel: KernelHandles,
    syscalls: NonNull<SyscallTable>,
}
unsafe impl Send for TrapRuntime {}
unsafe impl Sync for TrapRuntime {}
static_assertions::assert_impl_all!(TrapRuntime: Send, Sync);

// RFC-0003 (Phase 0): trap/syscall runtime must be deterministic and must not allocate.
// Keep runtime state in a single global slot: written once by the boot hart, read by every hart
// on every idle turn and every locked syscall — so a word to load, not a lock to take (P10).
static TRAP_RUNTIME: spin::Once<TrapRuntime> = spin::Once::new();

// TASK-0277 (A2a): the kernel "big lock" (BKL). Every materialization of `&mut` kernel
// subsystem references from `KernelHandles` happens under this lock, held for the FULL duration
// of use (via `KernelGuard`), not just for the pointer copy. Tier 1 of the lock hierarchy: BKL
// -> per-CPU run-queue locks -> leaf atomics; never acquire the BKL while holding a run-queue
// lock. Each of its words owns a cache line (TASK-0330 P4, `#[used]`: `sync::cache_line`).
#[used]
#[cfg_attr(target_os = "none", link_section = ".data.cache_line")]
static KERNEL_LOCK: CacheLine<crate::sync::spin_irq::SpinIrqLock<()>> =
    CacheLine::new(crate::sync::spin_irq::SpinIrqLock::new(()));

/// RAII access to the kernel subsystems: holds the BKL until dropped and
/// materializes the `&mut` set from the installed handles. Guards must NEVER be held across a
/// context switch that leaves via `sret` (A2b invariant).
pub(crate) struct KernelGuard {
    _bkl: crate::sync::spin_irq::SpinIrqGuard<'static, ()>,
    pub(super) handles: KernelHandles,
    /// Who took the lock (`lock_share`: a syscall number or a trap kind) and at which tick —
    /// the release adds the time between to that holder's sum (TASK-0330 P0).
    holder: usize,
    taken_at: u64,
}

impl Drop for KernelGuard {
    fn drop(&mut self) {
        // Recorded while the lock is still held (the fields drop after this body).
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            assert!(crate::sync::ranked::holds_none(), "ranked lock held past the kernel lock");
            let held = (riscv::register::time::read() as u64).saturating_sub(self.taken_at);
            crate::lock_share::record(self.holder, self.taken_at, held);
            super::budgets::note_long_hold(held, self.holder);
        }
    }
}

/// How often the kernel lock was taken (written under it) — a waiter reads it before and
/// after its wait to learn how often it was passed over.
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
#[used]
#[link_section = ".data.cache_line"]
static LOCK_TAKES: CacheLine<core::sync::atomic::AtomicU64> =
    CacheLine::new(core::sync::atomic::AtomicU64::new(0));

/// Who took the kernel lock last: `(cpu + 1) << 16 | holder` (written under it) — what a waiter
/// names when a hold stalls (`budgets::watch_stall`).
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
#[used]
#[link_section = ".data.cache_line"]
static LOCK_HOLDER: CacheLine<core::sync::atomic::AtomicUsize> =
    CacheLine::new(core::sync::atomic::AtomicUsize::new(0));

/// The CPU that took the kernel lock last and what for (`lock_share`'s holder id).
#[cfg(all(target_arch = "riscv64", target_os = "none"))]
pub(super) fn lock_holder() -> (usize, usize) {
    let raw = LOCK_HOLDER.load(core::sync::atomic::Ordering::Relaxed);
    ((raw >> 16).saturating_sub(1), raw & 0xffff)
}

impl KernelGuard {
    /// Takes the lock for `holder` (`lock_share`: a syscall number or a trap kind). Every take
    /// names its holder; there is no unnamed take.
    pub(crate) fn acquire_as(holder: usize) -> Result<Self, RuntimeKernelAccessFailure> {
        // A3: every hart serves the runtime; the BKL excludes. The wait is timed: a long spin
        // is cross-hart contention inflating IPC round-trips.
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        let t0 = riscv::register::time::read() as u64;
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        let takes_before = LOCK_TAKES.load(core::sync::atomic::Ordering::Relaxed);
        // P2 soft-realtime preference: cpu0 carries the pinned display/input chain
        // (service_topology::affinity_for), so it gets RIGHT OF WAY at the BKL — while cpu0 is
        // waiting, other harts back off before acquiring, letting cpu0 take the next release
        // instead of joining a convoy. Bounded (backoff limit) so background harts cannot starve.
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        let (bkl, deferred) = {
            use core::sync::atomic::{AtomicBool, Ordering};
            #[used]
            #[link_section = ".data.cache_line"]
            static CPU0_WAITING: CacheLine<AtomicBool> = CacheLine::new(AtomicBool::new(false));
            let me = crate::smp::cpu_current_id();
            let is_cpu0 = me.is_boot();
            if is_cpu0 {
                CPU0_WAITING.store(true, Ordering::Release);
            }
            let mut backoff = 0u32;
            // A wait names itself in this hart's activity tag from its first miss, and looks
            // every 1024 turns whether the hold it waits on has become a stall.
            let (mut turns, mut tag_before) = (0u32, None);
            let guard = loop {
                turns = turns.wrapping_add(1);
                if turns & 0x3ff == 0 {
                    super::budgets::watch_stall(t0);
                }
                if !is_cpu0 && CPU0_WAITING.load(Ordering::Acquire) && backoff < 200_000 {
                    backoff += 1;
                    // Same rule as the try_lock spin below: a backed-off hart
                    // holds no kernel state, so it must keep acking
                    // shootdowns (cpu0 itself may be the requester, waiting
                    // on exactly this hart while it defers to cpu0).
                    let _ = crate::smp::tlb::poll_mailbox(me);
                    core::hint::spin_loop();
                    continue;
                }
                // The first attempt takes; after a miss, a CAS only when the word reads free
                // (TTAS): a waiter's CAS each turn starved an LR/SC on its line (board, cycle 5).
                if tag_before.is_none() || !KERNEL_LOCK.is_locked() {
                    if let Some(guard) = KERNEL_LOCK.try_lock() {
                        break guard;
                    }
                }
                if tag_before.is_none() {
                    tag_before = Some(crate::smp::tlb::swap_activity(
                        crate::smp::tlb::ACT_LOCK_WAIT,
                        holder,
                    ));
                }
                // A hart waiting for the BKL holds no kernel state and spins masked: it answers a
                // pending TLB shootdown right here (a BKL-held shootdown on a spawn storm waited
                // 400 ms on a BKL waiter — `tlb shootdown ack timeout`, 2026-09-08).
                let _ = crate::smp::tlb::poll_mailbox(me);
                core::hint::spin_loop();
            };
            if is_cpu0 {
                CPU0_WAITING.store(false, Ordering::Release);
            }
            if let Some(tag) = tag_before {
                crate::smp::tlb::restore_activity(tag);
            }
            LOCK_HOLDER.store(((me.as_index() + 1) << 16) | (holder & 0xffff), Ordering::Relaxed);
            (guard, backoff)
        };
        #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
        let bkl = KERNEL_LOCK.lock();
        // One clock read serves both: the end of the wait is the start of the hold.
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        let taken_at = {
            let taken_at = riscv::register::time::read() as u64;
            let waited = taken_at.saturating_sub(t0);
            // Written under the lock: how often it changed hands while this hart waited.
            let passed_over = LOCK_TAKES
                .fetch_add(1, core::sync::atomic::Ordering::Relaxed)
                .wrapping_sub(takes_before);
            super::budgets::record_bkl_wait(t0, waited);
            // More than 1 ms of the platform's timebase spent spinning for the lock
            // (was the literal `10_000` ticks — 1 ms only at QEMU's 10 MHz).
            if waited > crate::hal::platform::ns_to_ticks(1_000_000) {
                static BKL_CONTENTION_LOGGED: core::sync::atomic::AtomicUsize =
                    core::sync::atomic::AtomicUsize::new(0);
                if BKL_CONTENTION_LOGGED.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 6 {
                    log_info!(
                        target: "smp",
                        "KINIT: bkl wait {}us cpu{}",
                        waited / super::budgets::ticks_per_us(),
                        crate::smp::cpu_current_id().as_index()
                    );
                }
            }
            super::budgets::note_long_wait(waited, holder, deferred, passed_over);
            taken_at
        };
        #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
        let taken_at = 0;
        let handles = TRAP_RUNTIME
            .get()
            .map(|runtime| runtime.kernel)
            .ok_or(RuntimeKernelAccessFailure::NotInstalled)?;
        Ok(Self { _bkl: bkl, handles, holder, taken_at })
    }

    /// Materializes the full `&mut` set. The borrows are tied to `&mut self`,
    /// so they end before the guard (and thus the BKL) is released.
    #[allow(clippy::type_complexity)]
    pub(crate) fn parts(
        &mut self,
    ) -> (
        &mut Scheduler,
        &mut task::TaskTable,
        &ipc::Router,
        &mut AddressSpaceManager,
        &'static dyn Timer,
        &crate::timer::HartTimers,
        &crate::waitset::WaitsetTable,
        &crate::fence::FenceTable,
    ) {
        // SAFETY: the handles point at 'static kernel state installed by install_runtime; the BKL
        // is held for these borrows, and each NonNull targets a distinct object (no aliasing).
        unsafe {
            (
                self.handles.scheduler.as_mut(),
                self.handles.tasks.as_mut(),
                self.handles.router.as_ref(),
                self.handles.spaces.as_mut(),
                &*self.handles.timer,
                self.handles.hart_timers.as_ref(),
                self.handles.waitsets.as_ref(),
                self.handles.fences.as_ref(),
            )
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum RuntimeKernelAccessFailure {
    NotInstalled,
}

/// Installs the runtime trap context using kernel subsystems and default syscall table.
pub fn install_runtime(
    scheduler: &mut Scheduler,
    tasks: &mut task::TaskTable,
    router: &mut ipc::Router,
    spaces: &mut AddressSpaceManager,
    timer: &'static dyn Timer,
    hart_timers: &mut crate::timer::HartTimers,
    waitsets: &mut crate::waitset::WaitsetTable,
    fences: &mut crate::fence::FenceTable,
    syscalls: &SyscallTable,
) -> TrapDomainId {
    if !crate::smp::cpu_current_id().is_boot() {
        panic!("trap runtime install must run on boot hart");
    }
    let syscalls_ptr = NonNull::new((syscalls as *const SyscallTable) as *mut SyscallTable)
        .expect("syscall table ptr");
    super::install_entries(router, waitsets, fences, timer, spaces, hart_timers);
    let runtime = TrapRuntime {
        kernel: KernelHandles {
            scheduler: NonNull::from(scheduler),
            tasks: NonNull::from(tasks),
            router: NonNull::from(router),
            spaces: NonNull::from(spaces),
            timer: timer as *const dyn Timer,
            hart_timers: NonNull::from(hart_timers),
            waitsets: NonNull::from(waitsets),
            fences: NonNull::from(fences),
        },
        syscalls: syscalls_ptr,
    };
    TRAP_RUNTIME.call_once(|| runtime);
    TrapDomainId::default()
}

/// Registers an additional trap domain (e.g. alternative syscall table).
#[allow(dead_code)]
pub fn register_trap_domain(syscalls: &SyscallTable) -> TrapDomainId {
    // Phase-0 runtime supports only the default domain.
    let _ = syscalls;
    TrapDomainId::default()
}

pub(crate) fn runtime_installed() -> bool {
    TRAP_RUNTIME.is_completed()
}

/// BKL-free handle copy for FAULT DIAGNOSTICS ONLY (read-only, best-effort).
///
/// Fault paths on the way to `panic!` may run while this hart already holds
/// the BKL (e.g. a kernel page fault inside a syscall) — acquiring
/// `KernelGuard` there would deadlock instead of printing. Never mutate
/// through these handles; every mutating path goes through `KernelGuard`.
pub(super) fn runtime_kernel_handles_diagnostic(
) -> Result<KernelHandles, RuntimeKernelAccessFailure> {
    TRAP_RUNTIME.get().map(|runtime| runtime.kernel).ok_or(RuntimeKernelAccessFailure::NotInstalled)
}

pub(super) fn runtime_domain(id: TrapDomainId) -> Option<NonNull<SyscallTable>> {
    let _ = id;
    TRAP_RUNTIME.get().map(|runtime| runtime.syscalls)
}

pub(super) fn runtime_default_domain() -> TrapDomainId {
    TrapDomainId::default()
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
            __trap_vector as usize,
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
/// the owning hart under the BKL; Relaxed is sufficient.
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
