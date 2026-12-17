// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the kernel's lock with a class (TASK-0330 P2, RFC-0102). A `RankedLock` is a spin
//! lock taken by ticket, first come first served (P11), that masks the hart's interrupts for
//! the hold (`spin_irq::IrqOffGuard`), and three things more: it asks the rank rule before
//! every take (debug builds and the `lock_rank_check` feature — the check is the lock's, no
//! caller can skip it), it books its class's waits and holds (`class_stats`), and a hart that
//! spins for it keeps answering shootdown requests, so a holder may wait for acknowledgements.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`ranked_tests.rs`: mutual exclusion over threads, the guard's release,
//!   the order of the waiters, the takes that never queue, the ticket's wrap, the refusals
//!   reaching a panic); the order rule itself in `lock_rank`
//! PUBLIC API: RankedLock::{new, with_key, set_key, lock, try_lock, lock_within}, RankedGuard,
//!   holds_none()
//! INVARIANTS: interrupts are off before the ticket is drawn and until the guard is gone; the
//!   hart's held ranks are touched with interrupts off only; a refusal panics before a ticket
//!   is drawn; a take draws its ticket with one atomic add and waits by reading `serving`, a
//!   release advances `serving` by one, so no hart is passed by one that arrived after it; a
//!   ticket once drawn is served — `try_lock` and `lock_within` draw one only when nobody holds
//!   or waits (one compare-and-swap, tried only after the words read equal) and never queue;
//!   the value is reached only through the guard whose ticket `serving` names; a take that did
//!   not wait pays for its site (P11) with one constant pointer stored into the guard, and a
//!   wait is written down after the take, from the lock's own holder word.
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::panic::Location;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::class_stats;
use super::lock_budget;
use super::lock_rank::Class;
use super::spin_irq::IrqOffGuard;

/// A spin lock of one class, taken in the order its takers arrived. Two locks of a class that
/// pairs are ordered by their key — the lock's address unless [`RankedLock::set_key`] gave it
/// one.
pub struct RankedLock<T> {
    /// The ticket the next take draws. `next - serving` (wrapping) is the queue: the holder and
    /// the harts waiting behind it; equal words: free.
    next: AtomicUsize,
    /// The ticket whose taker has the value; advanced by one at every release, by the holder
    /// alone. Machine words: both wrap, and only their equality is ever asked.
    serving: AtomicUsize,
    value: UnsafeCell<T>,
    class: Class,
    /// The ordering key plus one; 0: the lock's address orders it.
    key: AtomicUsize,
    /// Who took it last and what for, written with the lock held: `(cpu + 1) << 16 | by`
    /// (`lock_share`'s ids). What a waiter names when the hold stalls; stale while it is free
    /// and until the next in line has seen its turn.
    holder: AtomicUsize,
}

// SAFETY: the value is reached only through a `RankedGuard`, and a guard exists only for the
// one take whose ticket `serving` names: tickets are unique (each is one modification of
// `next`), `serving` names a ticket from the release before it until its own, and only that
// ticket's guard advances it. So one hart at a time has `&mut T`, handed from hart to hart —
// which is what `T: Send` allows; the release's `Release` add and the take's `Acquire` read of
// `serving` order one hold's writes before the next hold's reads. (`Send` is the auto trait:
// every field is `Send` when `T` is.)
unsafe impl<T: Send> Sync for RankedLock<T> {}

impl<T> RankedLock<T> {
    /// A free lock of `class` around `value`.
    pub const fn new(class: Class, value: T) -> Self {
        Self {
            next: AtomicUsize::new(0),
            serving: AtomicUsize::new(0),
            value: UnsafeCell::new(value),
            class,
            key: AtomicUsize::new(0),
            holder: AtomicUsize::new(0),
        }
    }

    /// [`RankedLock::new`] with its ordering key, for a static.
    pub const fn with_key(class: Class, key: usize, value: T) -> Self {
        Self {
            next: AtomicUsize::new(0),
            serving: AtomicUsize::new(0),
            value: UnsafeCell::new(value),
            class,
            key: AtomicUsize::new(key + 1),
            holder: AtomicUsize::new(0),
        }
    }

    /// Orders this lock within its class by `key` instead of by its address: a run queue by
    /// its CPU index, a process by its pid. Set once, before the lock is shared.
    pub fn set_key(&self, key: usize) {
        self.key.store(key.wrapping_add(1), Ordering::Release);
    }

    #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
    fn key(&self) -> usize {
        match self.key.load(Ordering::Acquire) {
            0 => self as *const Self as usize,
            key => key - 1,
        }
    }

    /// Takes the lock, waiting for it with interrupts off and shootdown requests answered: the
    /// harts that asked before this one take it first, none that asks later does.
    /// The caller's line is the take site a hold or a wait above its budget is named by.
    #[track_caller]
    pub fn lock(&self) -> RankedGuard<'_, T> {
        let site = Location::caller();
        let irq = IrqOffGuard::new();
        #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
        ranks::ask(self.class, self.key(), true);
        // The place in the line, by one atomic add: from here on the take is owed — nothing
        // below returns before `serving` names this ticket. The wait only reads: a waiter's
        // compare-and-swap every turn starved an LR/SC beside the held word (board, cycle 5).
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        let mut spin: Option<Spin> = None;
        while self.serving.load(Ordering::Acquire) != ticket {
            let wait = spin.get_or_insert_with(|| Spin::begin(self as *const Self as usize));
            if wait.turn() {
                self.watch_stall(wait.since);
            }
        }
        let taken_at = now();
        let waited = spin.map(|spin| self.waited(spin, taken_at, site));
        self.taken(irq, taken_at, waited, site)
    }

    /// Takes the lock if nobody holds it and nobody waits for it; draws no ticket otherwise.
    /// One attempt: the two words are read, and only when they read equal `next` is moved by
    /// one compare-and-swap from the ticket `serving` names — the ticket drawn is the one
    /// served, so the take is done when the swap is. A held lock is only read. (`serving` never
    /// passes `next` and neither goes back, so a swap that finds `next` at the ticket read from
    /// `serving` finds `serving` there too — short of the whole word's worth of takes between
    /// the two instructions, which is why the words are machine words.)
    #[inline]
    fn take_if_free(&self) -> bool {
        let serving = self.serving.load(Ordering::Acquire);
        self.next.load(Ordering::Relaxed) == serving
            && self
                .next
                .compare_exchange(
                    serving,
                    serving.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_ok()
    }

    /// Ends the wait of a take that had to spin and answers how long it was; one above the
    /// class's budget is written down for the window's report. Runs with the lock taken and
    /// before [`Self::taken`]: the holder word still names who held it last.
    #[cold]
    fn waited(&self, spin: Spin, taken_at: u64, site: &'static Location<'static>) -> u64 {
        let (turns, answered) = (spin.turns, spin.answered);
        let ticks = spin.end(taken_at);
        if lock_budget::over_wait(self.class, ticks) {
            let holder = self.holder.load(Ordering::Relaxed);
            let cells = class_stats::mine();
            lock_budget::note(lock_budget::Breach {
                class: self.class,
                ticks,
                cpu: cells.cpu(),
                by: cells.by(),
                site,
                kind: lock_budget::Kind::Wait {
                    turns,
                    answered,
                    holder_cpu: (holder >> 16).saturating_sub(1),
                    holder_by: holder & 0xffff,
                },
            });
        }
        ticks
    }

    /// Takes the lock within `tries` looks; `None`: it stayed held or waited for — or, where
    /// the check is built, this hart holds it itself. It never joins the line: a ticket cannot
    /// be given up, so every look is [`Self::try_lock`]'s attempt and a miss leaves the lock's
    /// words as they were. For the console, which must print whatever happened: a hart that
    /// died inside a hold gets `None`, not a second panic. Answers no shootdown and prints no
    /// stall: no holder of such a lock waits for anything.
    #[track_caller]
    pub fn lock_within(&self, tries: usize) -> Option<RankedGuard<'_, T>> {
        let site = Location::caller();
        let irq = IrqOffGuard::new();
        #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
        {
            if ranks::holds(self.class, self.key()) {
                return None;
            }
            ranks::ask(self.class, self.key(), true);
        }
        if self.take_if_free() {
            return Some(self.taken(irq, now(), None, site));
        }
        let since = now();
        for _ in 0..tries {
            core::hint::spin_loop();
            if self.take_if_free() {
                let taken_at = now();
                let waited = Some(taken_at.saturating_sub(since));
                return Some(self.taken(irq, taken_at, waited, site));
            }
        }
        None
    }

    /// Takes the lock if it is free right now: nobody holds it and nobody waits for it.
    #[track_caller]
    pub fn try_lock(&self) -> Option<RankedGuard<'_, T>> {
        let site = Location::caller();
        let irq = IrqOffGuard::new();
        #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
        ranks::ask(self.class, self.key(), false);
        if !self.take_if_free() {
            return None;
        }
        Some(self.taken(irq, now(), None, site))
    }

    /// Books a take and makes its guard. Only for the take whose ticket `serving` names: the
    /// guard it returns is the one way to the value.
    fn taken(
        &self,
        irq: IrqOffGuard,
        taken_at: u64,
        waited: Option<u64>,
        site: &'static Location<'static>,
    ) -> RankedGuard<'_, T> {
        let cells = class_stats::mine();
        cells.took(self.class, waited);
        #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
        ranks::took(self.class, self.key());
        self.holder.store(((cells.cpu() + 1) << 16) | cells.by(), Ordering::Relaxed);
        RankedGuard { lock: self, taken_at, cells, site, held: PhantomData, _irq: irq }
    }

    /// Looks whether the hold this hart waits for since `since` has become a stall, and names
    /// the holder (TASK-0330 P10: after the kernel lock, its waiters' line is gone).
    #[cold]
    fn watch_stall(&self, since: u64) {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            let raw = self.holder.load(Ordering::Relaxed);
            crate::trap::budgets::watch_ranked_stall(
                since,
                self.class.name(),
                self as *const Self as usize,
                (raw >> 16).saturating_sub(1),
                raw & 0xffff,
            );
        }
        #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
        let _ = since;
    }
}

/// The hold of a [`RankedLock`]; the lock is free and the interrupts are as before when it is
/// gone.
pub struct RankedGuard<'a, T> {
    lock: &'a RankedLock<T>,
    taken_at: u64,
    /// The cells of the hart that took it, looked up once: a hold ends on its hart.
    cells: &'static class_stats::HartCells,
    /// Where it was taken: what a hold above its budget is named by.
    site: &'static Location<'static>,
    /// The guard stands for `&mut T`: it goes to another thread, and is shared with one, only
    /// where that reference may.
    held: PhantomData<&'a mut T>,
    // Declared last: the interrupts come back after the lock is free.
    _irq: IrqOffGuard,
}

impl<T> Deref for RankedGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: this guard's ticket is the one `serving` names until its drop advances it, so
        // no other guard of the lock exists and nothing else reaches the value; the reference
        // lives no longer than the borrow of the guard.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for RankedGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref` — the one guard of the lock — and the guard itself is borrowed
        // exclusively for as long as the reference lives.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for RankedGuard<'_, T> {
    fn drop(&mut self) {
        let held = now().saturating_sub(self.taken_at);
        // The release: the next in line reads its ticket. One atomic add by the holder alone —
        // no other hart writes the word.
        self.lock.serving.fetch_add(1, Ordering::Release);
        self.cells.released(self.lock.class, held);
        if lock_budget::over(self.lock.class, held) {
            lock_budget::note(lock_budget::Breach {
                class: self.lock.class,
                ticks: held,
                cpu: self.cells.cpu(),
                by: self.cells.by(),
                site: self.site,
                kind: lock_budget::Kind::Hold,
            });
        }
        #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
        ranks::released(self.lock.class, self.lock.key());
    }
}

/// Whether the executing hart holds no ranked lock — what a switch and a return to user mode
/// require (RFC-0102). Always true where the check is not built.
#[must_use]
pub fn holds_none() -> bool {
    #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
    {
        let _irq = IrqOffGuard::new();
        ranks::none()
    }
    #[cfg(not(any(debug_assertions, feature = "lock_rank_check")))]
    {
        true
    }
}

#[inline]
fn now() -> u64 {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        riscv::register::time::read() as u64
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        0
    }
}

/// A hart's wait for a held lock.
struct Spin {
    since: u64,
    turns: u32,
    /// The turns that served a shootdown request: time the wait's clock holds and no holder
    /// took.
    answered: u32,
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    tag: usize,
}

impl Spin {
    #[cold]
    fn begin(_lock_at: usize) -> Self {
        Self {
            since: now(),
            turns: 0,
            answered: 0,
            // The stall line names what this hart spins for.
            #[cfg(all(target_arch = "riscv64", target_os = "none"))]
            tag: crate::smp::tlb::swap_activity(crate::smp::tlb::ACT_SPIN_WAIT, _lock_at),
        }
    }

    /// One turn of the wait. The holder may be waiting for this hart's shootdown
    /// acknowledgement: a hart with its interrupts off answers here. `true` every 1024 turns:
    /// look whether the hold has become a stall.
    #[inline]
    fn turn(&mut self) -> bool {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            let served = crate::smp::tlb::poll_mailbox(crate::smp::cpu_current_id());
            let served = served == crate::smp::tlb::TlbPollOutcome::Flushed;
            self.answered = self.answered.wrapping_add(u32::from(served));
        }
        core::hint::spin_loop();
        self.turns = self.turns.wrapping_add(1);
        self.turns & 0x3ff == 0
    }

    /// The wait is over at `taken_at`; answers how long it was.
    fn end(self, taken_at: u64) -> u64 {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        crate::smp::tlb::restore_activity(self.tag);
        taken_at.saturating_sub(self.since)
    }
}

/// The rank check: what the executing hart holds, asked before every take.
#[cfg(any(debug_assertions, feature = "lock_rank_check"))]
mod ranks {
    use super::super::lock_rank::{Class, Held, Refusal};

    #[cfg(target_os = "none")]
    fn with<R>(f: impl FnOnce(&mut Held) -> R) -> R {
        // SAFETY: the caller masked this hart's interrupts and the block is the hart's own, so
        // nothing else reads or writes it while `f` runs.
        f(unsafe { &mut *crate::smp::lock_ranks() })
    }

    #[cfg(not(target_os = "none"))]
    fn with<R>(f: impl FnOnce(&mut Held) -> R) -> R {
        std::thread_local! {
            static HELD: core::cell::RefCell<Held> = const { core::cell::RefCell::new(Held::EMPTY) };
        }
        HELD.with(|held| f(&mut held.borrow_mut()))
    }

    pub(super) fn ask(class: Class, key: usize, wait: bool) {
        let verdict =
            with(|held| if wait { held.check(class, key) } else { held.check_try(class, key) });
        if let Err(refusal) = verdict {
            refuse(class, key, refusal);
        }
    }

    pub(super) fn holds(class: Class, key: usize) -> bool {
        with(|held| held.holds(class, key))
    }

    pub(super) fn took(class: Class, key: usize) {
        with(|held| held.push(class, key));
    }

    pub(super) fn released(class: Class, key: usize) {
        with(|held| held.pop(class, key));
    }

    pub(super) fn none() -> bool {
        with(|held| held.is_empty())
    }

    /// A kernel bug: the names go to the console, then the hart dies (the panic's text is a
    /// literal — the handler prints no formatted message).
    #[cold]
    fn refuse(taking: Class, key: usize, refusal: Refusal) -> ! {
        let (under, held_key) = match refusal {
            Refusal::Inversion { held, .. } => (held, 0),
            Refusal::Order { held, .. } => (taking, held),
            Refusal::TooDeep => (Class::Leaf, 0),
        };
        named(taking, key, under, held_key);
        match refusal {
            Refusal::Inversion { .. } => panic!("lock rank inversion"),
            Refusal::Order { .. } => panic!("lock order within a class"),
            Refusal::TooDeep => panic!("lock nest too deep"),
        }
    }

    #[cfg(target_os = "none")]
    fn named(taking: Class, key: usize, under: Class, held_key: usize) {
        log_error!(
            target: "lock",
            "KPANIC: lock {} 0x{:x} taken under {} 0x{:x}",
            taking.name(),
            key,
            under.name(),
            held_key
        );
    }

    #[cfg(not(target_os = "none"))]
    fn named(_taking: Class, _key: usize, _under: Class, _held_key: usize) {}
}

#[cfg(all(test, not(target_os = "none")))]
#[path = "ranked_tests.rs"]
mod tests;
