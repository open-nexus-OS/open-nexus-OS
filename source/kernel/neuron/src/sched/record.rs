// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a task's scheduling record — its saved frame and who holds it (TASK-0363 P2 S2).
//! A record lives at a fixed address for the life of the kernel: the first 64 in a static block,
//! the rest in blocks of 64 allocated as pids are handed out and never moved or freed (pids are
//! never reused). So the hart that takes a task off its queue reaches the task's frame without
//! a lock and without the task table, which moves when it grows (S3's dispatch).
//! The frame is guarded by its owner word, not by a lock: written before the enqueue, read after
//! the pick, touched by nobody in between (`run_queue::Owner`). Every access checks that rule and
//! names the call site that broke it — the tripwire S3 needs before the lock goes.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the owner rule in `run_queue_tests.rs` (host); every QEMU lane and the board
//!   ladder fail on a `KINIT: FAIL frame owner` line
//! INVARIANTS: a record's address never changes; a pid's record is claimed once, before its task
//!   exists; the frame is touched only by a hart `Owner::may_touch` admits; a pid's timed-waiters
//!   bit is set in the thread hold that makes a timed wait visible, before its deadline lowers
//!   the walk's bounds, and cleared only in a hold of that lock that finds no timed wait
//!   (TASK-0330 P4, `sync::noted_bound`)

use core::cell::UnsafeCell;
use core::ptr::null_mut;
use core::sync::atomic::{
    AtomicBool, AtomicI64, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};

use crate::run_queue::Owner;
use crate::sched::QosClass;
use crate::sync::loan_word::Loan;
use crate::sync::lock_rank::Class;
use crate::sync::ranked::{RankedGuard, RankedLock};
use crate::sync::wait_word::Wait;
use crate::task::completion::CallState;
use crate::task::life::Orders;
use crate::task::{BlockReason, Pending};
use crate::trap::fp::Held;
use crate::trap::TrapFrame;
use crate::types::{CpuId, Pid};
use nexus_sched::CpuSet;

mod process;
mod view;

pub use process::{Caps, Estate, Life, Process};
pub use view::{born, held, leave_word, note_released, Words, WORDS};

/// Records a block holds.
const BLOCK: usize = 64;
/// Blocks the directory holds: 65 536 tasks — a spawn past it is refused (`claim`).
const BLOCKS: usize = 1024;

/// One task's scheduling record, on cache lines of its own: `owner` is passed by a
/// compare-and-swap and shared its line with the NEXT pid's frame, which another hart writes.
#[repr(align(64))]
pub struct Record {
    owner: AtomicU32,
    frame: UnsafeCell<TrapFrame>,
    /// The floating-point and vector states the task owns (TASK-0362) — held like the frame.
    fp: UnsafeCell<Held>,
    /// The task's address space as its dispatch needs it (S3: the switch without the kernel
    /// lock): the raw handle (0 = none), its `satp` and its cache-maintenance right. Written by
    /// the address-space manager where it records the task as the space's owner, read by the
    /// hart that dispatches the task.
    space: AtomicU32,
    satp: AtomicUsize,
    cache: AtomicBool,
    /// The time harts ran the task, in ns (TASK-0363 P3: the meter — charged by the hart it
    /// left whenever a hart's running task changes, `sched::meter`).
    runtime_ns: AtomicU64,
    /// Its lag in the fair class as it last left a hart without a requeue (a block): what its
    /// next wake is placed by (`run_queue::Task::lag`).
    lag: AtomicI64,
    /// Its shares (TASK-0042, 1–1000; 100 by default): its weight in the fair class with its
    /// class (`run_queue::weight_of`).
    shares: AtomicU32,
    /// The reservation it holds (a raw `nexus_sched::ReservationId`; 0: none).
    reservation: AtomicU64,
    /// A time right on loan: the one it runs with while it serves a call, the task it lent its
    /// own to (`sched::loan`).
    loan: Loan,
    /// Its place among the waiters of a word (RFC-0124 §2; `view::WORDS`).
    word: crate::futex::Node,
    /// Its home CPU — where a wake starts looking for a hart — and the CPUs it may run on (B,
    /// TASK-0042, RFC-0118; bit N = logical CPU N). Words, not the thread lock's content: a
    /// thief reads them under a victim's queue lock, which ranks above the thread lock.
    home: AtomicU32,
    affinity: AtomicU64,
    /// The identity the kernel stamps on every message the task sends (its service name's
    /// hash, set once at its spawn; 0: none) — read by a send without the task table.
    service_id: AtomicU64,
    /// When the task last took a message from a queue (ns; TASK-0330 P2): its reply reads how
    /// long it worked on the request (`ipc_stats::record_call_round_trip`).
    received_ns: AtomicU64,
    /// The orders other harts left while the task ran elsewhere (ADR-0082: a kill, a freeze) —
    /// a word changed by single AMOs, so the task's own trap entry asks without a lock.
    pending: Orders,
    /// The pid is a task's (`view::is_born`): a lookup's whole question. Set once, at the birth.
    born: AtomicBool,
    /// The process it is a task of (ADR-0105): its leader's pid — its own, unless it is a
    /// thread. Written once, in its birth, before `born`; read with no lock (`view`).
    process_pid: AtomicU32,
    /// Written before the task runs, read by the hart that runs it: its trap domain, and its
    /// guard pages for a fault report (0: none).
    trap_domain: AtomicUsize,
    stack_guard: AtomicUsize,
    info_guard: AtomicUsize,
    /// The thread lock (RFC-0102 rank 6) and what a block and a wake decide in one hold of it.
    thread: RankedLock<Thread>,
    /// The process lock (rank 2, keyed by pid: a parent's before its child's, a leader's
    /// before its thread's) and what it guards: its table, its lifecycle, its estate.
    process: RankedLock<Process>,
}

/// What a block and a wake read and change together (TASK-0330 P2, ADR-0102): whether the
/// thread waits and for what, and where a wake puts it. At the record's fixed address, so a
/// waker needs neither the task table nor any lock but this one.
pub struct Thread {
    /// Where it is between running and waiting (`sync::wait_word`).
    pub wait: Wait,
    /// What it waits for, from its `prepare` until its wait ends.
    pub reason: Option<BlockReason>,
    /// TASK-0363 P8: the CPU it last blocked on — whose timer its deadline is armed on.
    pub blocked_on: CpuId,
    /// Its class on a run queue.
    pub qos: QosClass,
    /// ADR-0082: frozen by its parent — a wake only ends its wait, the thaw enqueues it.
    pub frozen: bool,
    /// On no queue until a resume: not started yet by its parent, or parked by a freeze.
    pub suspended: bool,
    /// Its parent has not started it: only the parent's own resume does — a thaw of its
    /// process leaves it for that.
    pub unstarted: bool,
    /// The call it committed and waits to be answered (TASK-0054C P4a): the peer that answers
    /// finishes it in this record's frame, under this lock, while the thread is blocked.
    pub call: Option<CallState>,
    /// A selftest's bookkeeping task: while it has no space and no pc, a wake ends its wait
    /// and enqueues nothing.
    pub dummy: bool,
}

impl Thread {
    const fn new() -> Self {
        Self {
            wait: Wait::Running,
            reason: None,
            blocked_on: CpuId::BOOT,
            qos: QosClass::Normal,
            frozen: false,
            suspended: false,
            unstarted: false,
            call: None,
            dummy: false,
        }
    }

    /// Whether it left its hart to wait.
    pub fn is_blocked(&self) -> bool {
        self.wait == Wait::Blocked
    }

    /// Ends the wait it is in, at whichever step (a wake, a kill, an answer it found itself).
    pub fn end_wait(&mut self) {
        self.wait = Wait::Running;
        self.reason = None;
    }

    /// The wait with a deadline it is in — blocked, or preparing to — as the deadline walk reads
    /// it in one hold; `None` while it does not wait, or waits without a deadline (none, or 0:
    /// forever). A preparing wait has lowered the walk's bounds in the hold that set it.
    pub fn timed_wait(&self) -> Option<TimedWait> {
        if !matches!(self.wait, Wait::Blocked | Wait::Preparing) {
            return None;
        }
        let reason = self.reason?;
        let deadline_ns = reason.deadline_ns().filter(|&ns| ns != 0)?;
        Some(TimedWait {
            reason,
            deadline_ns,
            blocked_on: self.blocked_on,
            blocked: self.is_blocked(),
        })
    }
}

/// A wait with a deadline, as one hold of the thread lock found it ([`Thread::timed_wait`]).
#[derive(Debug, Clone, Copy)]
pub struct TimedWait {
    pub reason: BlockReason,
    pub deadline_ns: u64,
    /// The CPU it blocks on: whose timer and own floor its deadline is armed on.
    pub blocked_on: CpuId,
    /// Blocked already (else preparing: pending at its deadline whatever the clock says).
    pub blocked: bool,
}

// SAFETY: the frame and the floating-point states are reached only through their accessors,
// whose callers hold them by the owner protocol: the running hart its task's; a free task's its
// spawn before the birth, its thread lock's holder while it waits, its exit and reap after the
// death — never two harts at once (`Owner::may_touch`, checked). The rest are atomics or locks.
unsafe impl Sync for Record {}

/// A task's address space as a dispatch switches to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceView {
    pub raw: u32,
    pub satp: usize,
    pub cache: bool,
}

impl Record {
    const fn new() -> Self {
        Self {
            owner: AtomicU32::new(0),
            frame: UnsafeCell::new(TrapFrame::EMPTY),
            fp: UnsafeCell::new(Held::NONE),
            space: AtomicU32::new(0),
            satp: AtomicUsize::new(0),
            cache: AtomicBool::new(false),
            runtime_ns: AtomicU64::new(0),
            lag: AtomicI64::new(0),
            shares: AtomicU32::new(100),
            reservation: AtomicU64::new(0),
            loan: Loan::new(),
            word: crate::futex::Node::new(),
            home: AtomicU32::new(0),
            affinity: AtomicU64::new(0),
            service_id: AtomicU64::new(0),
            received_ns: AtomicU64::new(0),
            pending: Orders::new(),
            born: AtomicBool::new(false),
            process_pid: AtomicU32::new(0),
            trap_domain: AtomicUsize::new(0),
            stack_guard: AtomicUsize::new(0),
            info_guard: AtomicUsize::new(0),
            thread: RankedLock::new(Class::Thread, Thread::new()),
            process: RankedLock::new(Class::Process, Process::new()),
        }
    }

    /// The identity its messages carry.
    pub fn service_id(&self) -> u64 {
        self.service_id.load(Ordering::Acquire)
    }

    /// Its messages carry `id` from here on.
    pub fn set_service_id(&self, id: u64) {
        self.service_id.store(id, Ordering::Release);
    }

    /// It took a message from a queue at `now`.
    pub fn note_received(&self, now: u64) {
        self.received_ns.store(now, Ordering::Relaxed);
    }

    /// When it last took a message from a queue (0: never).
    pub fn received_ns(&self) -> u64 {
        self.received_ns.load(Ordering::Relaxed)
    }

    /// The order left for the task, if any (a kill before a freeze).
    pub fn pending(&self) -> Option<Pending> {
        self.pending.peek()
    }

    /// The order word: left by any hart, taken by the task's own, each by one AMO.
    pub fn orders(&self) -> &Orders {
        &self.pending
    }

    /// Its home CPU.
    pub fn home(&self) -> CpuId {
        CpuId::from_raw(self.home.load(Ordering::Acquire) as u16)
    }

    /// It is homed on `cpu` now (a wake's placement, a steal, a pin).
    pub fn set_home(&self, cpu: CpuId) {
        self.home.store(cpu.as_index() as u32, Ordering::Release);
    }

    /// The CPUs it may run on.
    pub fn affinity(&self) -> CpuSet {
        CpuSet::from_bits(self.affinity.load(Ordering::Acquire))
    }

    /// It may run on `set` (admitted by the caller).
    pub fn set_affinity(&self, set: CpuSet) {
        self.affinity.store(set.bits(), Ordering::Release);
    }

    /// The thread's wait state and wake inputs, under its lock. The caller is the take site.
    #[track_caller]
    pub fn thread(&self) -> RankedGuard<'_, Thread> {
        self.thread.lock()
    }

    /// A new task's thread state (its spawn, before anything can wake it). `blocked`: a
    /// bookkeeping task that runs only once something wakes it.
    pub fn start(&self, qos: QosClass, home: CpuId, affinity: CpuSet, blocked: bool) {
        let wait = if blocked { Wait::Blocked } else { Wait::Running };
        self.set_home(home);
        self.set_affinity(affinity);
        *self.thread() = Thread { wait, qos, ..Thread::new() };
    }

    /// The task ran `ns` more on a hart (`sched::meter`).
    pub fn add_runtime(&self, ns: u64) {
        self.runtime_ns.fetch_add(ns, Ordering::Relaxed);
    }

    /// The time harts ran the task so far (ns).
    pub fn runtime_ns(&self) -> u64 {
        self.runtime_ns.load(Ordering::Relaxed)
    }

    /// Its lag as it left its hart (a block).
    pub fn set_lag(&self, lag: i64) {
        self.lag.store(lag, Ordering::Relaxed);
    }

    /// The lag its next arrival is placed by.
    pub fn lag(&self) -> i64 {
        self.lag.load(Ordering::Relaxed)
    }

    /// Its shares (inherited at its spawn, set by `SCHED_OP_SET_SHARES`, clamped by the caller):
    /// its weight from its next arrival on a hart.
    pub fn set_shares(&self, shares: u16) {
        self.shares.store(u32::from(shares), Ordering::Relaxed);
    }

    /// Its shares.
    pub fn shares(&self) -> u16 {
        self.shares.load(Ordering::Relaxed) as u16
    }

    /// The reservation it holds (raw), 0 for none.
    pub fn reservation(&self) -> u64 {
        self.reservation.load(Ordering::Acquire)
    }

    /// It holds reservation `raw` now (0: none).
    pub fn set_reservation(&self, raw: u64) {
        self.reservation.store(raw, Ordering::Release);
    }

    /// Its part in a loan of a time right.
    pub fn loan(&self) -> &Loan {
        &self.loan
    }

    /// Its place among the waiters of a word.
    pub fn word(&self) -> &crate::futex::Node {
        &self.word
    }

    /// The task now owns space `view` (the manager's `attach`, in the space's lock).
    pub fn set_space(&self, view: SpaceView) {
        self.satp.store(view.satp, Ordering::Relaxed);
        self.cache.store(view.cache, Ordering::Relaxed);
        self.space.store(view.raw, Ordering::Release);
    }

    /// The task no longer owns space `raw` (the manager's `detach`).
    pub fn clear_space(&self, raw: u32) {
        let _ = self.space.compare_exchange(raw, 0, Ordering::AcqRel, Ordering::Acquire);
    }

    /// The task's space was granted cache maintenance (ADR-0079).
    pub fn grant_cache(&self) {
        self.cache.store(true, Ordering::Release);
    }

    /// The task's space as its dispatch switches to it; `None` without one.
    pub fn space(&self) -> Option<SpaceView> {
        let raw = self.space.load(Ordering::Acquire);
        (raw != 0).then(|| SpaceView {
            raw,
            satp: self.satp.load(Ordering::Relaxed),
            cache: self.cache.load(Ordering::Acquire),
        })
    }

    /// The task's floating-point states (held as the frame is).
    #[track_caller]
    pub fn fp(&self) -> &Held {
        self.check(false);
        // SAFETY: the holder rule, as for `frame`.
        unsafe { &*self.fp.get() }
    }

    /// The task's floating-point states if this hart holds the record, `None` otherwise — for
    /// `TaskTable::set_current`, which a dispatch calls with the task it picked and the kernel
    /// selftests call to act as a task that is still queued (they run none of its code, so it
    /// has no floating-point context there; the frame rule still names a real breach).
    pub fn fp_if_held(&self) -> Option<&Held> {
        let hart = crate::smp::cpu_current_id().as_index() as u16;
        let held = self.owner().is_some_and(|owner| owner.may_touch(hart));
        // SAFETY: the holder rule, as for `frame` — checked just above.
        held.then(|| unsafe { &*self.fp.get() })
    }

    /// The task's floating-point states, to change (held as the frame is).
    #[track_caller]
    #[allow(clippy::mut_from_ref)]
    pub fn fp_mut(&self) -> &mut Held {
        self.check(true);
        // SAFETY: the holder rule, as for `frame_mut`.
        unsafe { &mut *self.fp.get() }
    }

    /// The scheduler hands the record on (under the queue lock of the hart concerned).
    pub fn set_owner(&self, owner: Owner) {
        self.owner.store(owner.encode(), Ordering::Release);
    }

    /// Who holds the record now (`None`: a word no `Owner` wrote). It names a hart for certain
    /// only as read under that hart's queue lock (`run_queue::owner`).
    pub fn owner(&self) -> Option<Owner> {
        Owner::decode(self.owner.load(Ordering::Acquire))
    }

    /// Whether no queue and no hart holds the record (a blocked, a new, a parked thread's). Read
    /// under the thread's lock it stays true for that hold: a wake, a thaw and a start queue a
    /// free record only in a hold of the thread's lock (a spawn queues nothing).
    pub fn is_free(&self) -> bool {
        self.owner.load(Ordering::Acquire) == Owner::Free.encode()
    }

    /// Hands the record from `from` to `to` if `from` still holds it.
    pub fn pass(&self, from: Owner, to: Owner) -> bool {
        self.owner
            .compare_exchange(from.encode(), to.encode(), Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// The saved frame. The caller is the record's holder (`Owner::may_touch`).
    #[track_caller]
    pub fn frame(&self) -> &TrapFrame {
        self.check(false);
        // SAFETY: the holder rule — no hart writes this frame while the holder reads it.
        unsafe { &*self.frame.get() }
    }

    /// The saved frame, to change. The caller is the record's holder, and borrows it once.
    #[track_caller]
    #[allow(clippy::mut_from_ref)]
    pub fn frame_mut(&self) -> &mut TrapFrame {
        self.check(true);
        // SAFETY: the holder rule — exactly one hart holds the record: the task's running hart,
        // or the one that holds it free (its spawn, its thread lock's holder, its exit or reap).
        unsafe { &mut *self.frame.get() }
    }

    /// Names a call site that touches a frame it does not hold: the first few, FAIL-shaped, so
    /// the lane or the board ladder that meets one goes red.
    #[track_caller]
    fn check(&self, write: bool) {
        let raw = self.owner.load(Ordering::Acquire);
        let hart = crate::smp::cpu_current_id().as_index() as u16;
        if Owner::decode(raw).is_some_and(|owner| owner.may_touch(hart)) {
            return;
        }
        static NAMED: AtomicUsize = AtomicUsize::new(0);
        if NAMED.fetch_add(1, Ordering::Relaxed) < 8 {
            let at = core::panic::Location::caller();
            log_error!(
                target: "sched",
                "KINIT: FAIL frame owner (owner={:?} hart={} write={} at={}:{})",
                Owner::decode(raw),
                hart,
                write,
                at.file(),
                at.line()
            );
        }
    }
}

/// Pids `0..64`: the bootstrap task and the first spawns, without an allocation.
static FIRST: [Record; BLOCK] = [const { Record::new() }; BLOCK];
/// Blocks `1..`: allocated by `claim`, never freed.
static BLOCKS_AT: [AtomicPtr<Record>; BLOCKS] = [const { AtomicPtr::new(null_mut()) }; BLOCKS];

/// The timed waiters (TASK-0330 P4): bit `pid % 64` of word `pid / 64` is set while the thread
/// may wait with a deadline — by its block, in the thread hold that makes the wait visible and
/// before the wait lowers the walk's bounds; cleared by the deadline walk alone, inside a hold of
/// that thread lock that finds no timed wait. So the walk looks at the timed waiters and a word
/// per block, not at every record: pids are never reused, and a dead task's record would cost a
/// lock and a class-stats update at every walk.
static TIMED: [AtomicU64; BLOCKS] = [const { AtomicU64::new(0) }; BLOCKS];
/// One past the highest block a timed wait was set in: how far the walk reads.
static TIMED_BLOCKS: AtomicUsize = AtomicUsize::new(0);

/// `pid` waits with a deadline — called in its thread hold (`thread`: what the hold found, the
/// wait already visible), before its deadline lowers the walk's bounds.
pub fn set_timed(pid: Pid, thread: &Thread) {
    debug_assert!(thread.timed_wait().is_some(), "timed bit set for no timed wait");
    let (block, bit) = (pid.as_index() / BLOCK, pid.as_index() % BLOCK);
    if let Some(word) = TIMED.get(block) {
        // The reach first: a walk that reads the bit reads its block.
        TIMED_BLOCKS.fetch_max(block + 1, Ordering::SeqCst);
        word.fetch_or(1 << bit, Ordering::SeqCst);
    }
}

/// `pid` waits with no deadline — called in its thread hold whose look found no timed wait
/// (`thread`), by the deadline walk: a later timed wait sets the bit again in its own hold.
pub fn clear_timed(pid: Pid, thread: &Thread) {
    debug_assert!(thread.timed_wait().is_none(), "timed bit cleared under a timed wait");
    let (block, bit) = (pid.as_index() / BLOCK, pid.as_index() % BLOCK);
    if let Some(word) = TIMED.get(block) {
        word.fetch_and(!(1 << bit), Ordering::SeqCst);
    }
}

/// The index as the deadline walk reads it — after its bounds were cleared: each block's first
/// pid and its word, each word read as the walk reaches it.
pub fn timed_words() -> impl Iterator<Item = (Pid, u64)> {
    let blocks = TIMED_BLOCKS.load(Ordering::SeqCst).min(BLOCKS);
    TIMED[..blocks]
        .iter()
        .enumerate()
        .map(|(block, word)| (Pid::from_raw((block * BLOCK) as u32), word.load(Ordering::SeqCst)))
}

/// The record of `pid`, if it was claimed (a pid past the directory, or one no task holds — a
/// selftest's probe id — has none).
pub fn get(pid: Pid) -> Option<&'static Record> {
    let (block, at) = (pid.as_index() / BLOCK, pid.as_index() % BLOCK);
    if block == 0 {
        return FIRST.get(at);
    }
    let base = BLOCKS_AT.get(block)?.load(Ordering::Acquire);
    if base.is_null() {
        return None;
    }
    // SAFETY: a non-null entry points at a leaked block of `BLOCK` records that is never freed
    // or moved; `at < BLOCK`.
    Some(unsafe { &*base.add(at) })
}

/// The bootstrap task's record (pid 0, the static block — nothing to allocate, nothing to fail).
pub fn bootstrap(frame: TrapFrame) -> &'static Record {
    let record = &FIRST[0];
    record.process.set_key(0);
    record.set_owner(Owner::Free);
    *record.frame_mut() = frame;
    record
}

/// A spawn could not get a record: the directory is full or the heap refused a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRecord;

/// A spawn without a record is refused as one without memory (bounded, explicit).
impl From<NoRecord> for crate::task::SpawnError {
    fn from(_: NoRecord) -> Self {
        Self::OutOfMemory
    }
}

/// Claims the record of a pid handed out now, by the spawn that took it, before its task is born
/// (a pid given back is claimed again by its next spawn): free, holding `frame`.
pub fn claim(pid: Pid, frame: TrapFrame) -> Result<&'static Record, NoRecord> {
    let block = pid.as_index() / BLOCK;
    let Some(slot) = BLOCKS_AT.get(block) else {
        // A pid is one task's for the life of the kernel, a thread's as much as a process's:
        // the directory's size is the number of spawns a boot has. Said once, by name.
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            log_error!(target: "task", "KINIT: task records spent (spawns={})", BLOCKS * BLOCK);
        }
        return Err(NoRecord);
    };
    if block != 0 && slot.load(Ordering::Acquire).is_null() {
        let mut fresh = alloc::vec::Vec::new();
        fresh.try_reserve_exact(BLOCK).map_err(|_| NoRecord)?;
        fresh.extend((0..BLOCK).map(|_| Record::new()));
        let base = alloc::boxed::Box::into_raw(fresh.into_boxed_slice()) as *mut Record;
        if slot.compare_exchange(null_mut(), base, Ordering::AcqRel, Ordering::Acquire).is_err() {
            // SAFETY: `base` came from `Box::into_raw` above and was published nowhere.
            drop(unsafe {
                alloc::boxed::Box::from_raw(core::ptr::slice_from_raw_parts_mut(base, BLOCK))
            });
        }
    }
    let record = get(pid).ok_or(NoRecord)?;
    record.process.set_key(pid.as_index());
    record.set_owner(Owner::Free);
    *record.frame_mut() = frame;
    Ok(record)
}
