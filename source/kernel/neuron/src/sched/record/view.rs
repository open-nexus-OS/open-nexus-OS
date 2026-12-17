// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a task as its callers read and change it (TASK-0330 P10: a task is its record).
//! Three kinds of access, by what they cost: a plain word (a load or a store, any hart, any
//! time), a short hold of the thread lock (rank 6), a short hold of the process lock (rank 2).
//! Every hold is inside its accessor and copies the value out — what it displaces (an endpoint
//! pin) is dropped after it. A caller that holds a process lock, or anything ranked above it,
//! calls none of the process-lock accessors: it reads `life` and `estate` of its own hold.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: every QEMU lane; the lock order on the rank-check lanes
//! INVARIANTS: no accessor returns a guard but `process`, `caps` and (in `record`) `thread`;
//!   `born` is set in the birth's holds and never cleared — a pid without it is nobody's

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::{get, Caps, Life, Process, Record, Thread, BLOCK, BLOCKS};
use crate::cap::PinnedEndpoint;
use crate::image_allocs::ImageAllocs;
use crate::mm::AsHandle;
use crate::sched::QosClass;
use crate::sync::ranked::RankedGuard;
use crate::task::life::Refused;
use crate::task::{BlockReason, UserGuardInfo};
use crate::trap::TrapDomainId;
use crate::types::Pid;

/// The waiters of every word of every address space (RFC-0124 §2).
pub static WORDS: crate::futex::FutexTable = crate::futex::FutexTable::new();

/// Where the table finds a waiter's node: the thread's record. Id 0 names nobody.
pub struct Words;

impl crate::futex::Nodes for Words {
    fn node(&self, id: u32) -> Option<&crate::futex::Node> {
        get(Pid::from_raw(id)).filter(|_| id != 0).map(Record::word)
    }
}

/// Thread `pid` waits on no word any more — its deadline passed, it dies, or its own call
/// ends. A mark a wake left stays. Whether it was waiting.
pub fn leave_word(pid: Pid) -> bool {
    WORDS.unlink(&Words, pid.as_raw())
}

/// Every task — live, dying, a tombstone — in pid order, each record as it is now: a diagnostic
/// walk reads them one lock at a time, or none. The first block not allocated ends it.
pub fn born() -> impl Iterator<Item = (Pid, &'static Record)> {
    (0..(BLOCKS * BLOCK) as u32)
        .map(Pid::from_raw)
        .map_while(|pid| get(pid).map(|rec| (pid, rec)))
        .filter(|(_, rec)| rec.is_born())
}

/// Tasks born and not yet released: live, dying, or a zombie nobody has reaped. A tombstone is
/// not among them.
static HELD: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// How many tasks are born and not yet released (`mm_stats`' `tasks`).
pub fn held() -> usize {
    HELD.load(Ordering::Relaxed)
}

/// A dead task was released (`TaskTable::release`): its record is a tombstone from here on.
pub fn note_released() {
    HELD.fetch_sub(1, Ordering::Relaxed);
}

/// Plain words: no lock.
impl Record {
    /// Whether the pid is a task's — live, dying or a tombstone. A lookup's whole question:
    /// authority over the task is never this word but a look under its process lock.
    pub fn is_born(&self) -> bool {
        self.born.load(Ordering::Acquire)
    }

    /// The task exists from here on (in its birth's holds; once per pid — a born pid is not
    /// handed out again).
    pub fn set_born(&self) {
        self.born.store(true, Ordering::Release);
        HELD.fetch_add(1, Ordering::Relaxed);
    }

    /// The process it is a task of (ADR-0105): its leader's pid — its own, unless it is a
    /// thread. The principal: whose table its capabilities are in, who owns what it creates,
    /// whose children its children are. A word, so a lookup of the table takes one lock.
    pub fn process_pid(&self) -> Pid {
        Pid::from_raw(self.process_pid.load(Ordering::Acquire))
    }

    /// Its process, written once in its birth's holds, before `set_born`.
    pub fn set_process_pid(&self, leader: Pid) {
        self.process_pid.store(leader.as_raw(), Ordering::Release);
    }

    /// The trap domain (syscall table) it was spawned into.
    pub fn trap_domain(&self) -> TrapDomainId {
        TrapDomainId(self.trap_domain.load(Ordering::Acquire))
    }

    /// Its trap domain, written before it runs.
    pub fn set_trap_domain(&self, domain: TrapDomainId) {
        self.trap_domain.store(domain.0, Ordering::Release);
    }

    /// Its guard pages, for the fault report of the hart that runs it (diagnostics only).
    pub fn user_guard_info(&self) -> Option<UserGuardInfo> {
        let stack_guard_va = self.stack_guard.load(Ordering::Acquire);
        let info = self.info_guard.load(Ordering::Acquire);
        (stack_guard_va != 0)
            .then_some(UserGuardInfo { stack_guard_va, info_guard_va: (info != 0).then_some(info) })
    }

    /// The address space it runs in: the word its dispatch reads, written where the space's
    /// manager records it as an owner (`attach`) and cleared at its `detach` — from its spawn to
    /// its release, the space its estate owns. No lock: a caller may hold any.
    pub fn address_space(&self) -> Option<AsHandle> {
        self.space().and_then(|view| AsHandle::from_raw(view.raw))
    }

    /// Its guard pages, written before it runs (no guard page is at 0).
    pub fn set_user_guard_info(&self, info: UserGuardInfo) {
        self.info_guard.store(info.info_guard_va.unwrap_or(0), Ordering::Release);
        self.stack_guard.store(info.stack_guard_va, Ordering::Release);
    }
}

/// Short holds of the thread lock.
impl Record {
    /// Its scheduling class.
    pub fn qos(&self) -> QosClass {
        self.thread().qos
    }

    /// Its scheduling class from its next enqueue on.
    pub fn set_qos(&self, qos: QosClass) {
        self.thread().qos = qos;
    }

    /// ADR-0082: frozen by its parent, waiting for the thaw.
    pub fn is_frozen(&self) -> bool {
        self.thread().frozen
    }

    /// ADR-0082: parked by a freeze — nobody but the thaw starts it.
    pub fn is_parked(&self) -> bool {
        let thread = self.thread();
        thread.frozen && thread.suspended
    }

    /// Whether it left its hart to wait.
    pub fn is_blocked(&self) -> bool {
        self.thread().is_blocked()
    }

    /// What it waits for, while it is blocked.
    pub fn block_reason(&self) -> Option<BlockReason> {
        let thread = self.thread();
        thread.reason.filter(|_| thread.is_blocked())
    }

    /// What it waits for — blocked, or between the two steps of its block (a waker's look: a
    /// wake of a wait that is only prepared is kept for its commit).
    pub fn wait_reason(&self) -> Option<BlockReason> {
        let thread = self.thread();
        thread.reason.filter(|_| thread.wait != crate::sync::wait_word::Wait::Running)
    }

    /// The thread's state if nobody holds its lock now (a diagnostic never waits).
    #[track_caller]
    pub fn try_thread(&self) -> Option<RankedGuard<'_, Thread>> {
        self.thread.try_lock()
    }
}

/// The process lock, and short holds of it.
impl Record {
    /// The process lock, held: the table, the lifecycle and the estate of one look. Never
    /// across a block, and a second process's only in ascending pid. The caller is the take site.
    #[track_caller]
    pub fn process(&self) -> RankedGuard<'_, Process> {
        self.process.lock()
    }

    /// The process lock if nobody holds it now (a diagnostic never waits).
    #[track_caller]
    pub fn try_process(&self) -> Option<RankedGuard<'_, Process>> {
        self.process.try_lock()
    }

    /// Its process's capability table (ADR-0105): the leader's process lock, held for the table
    /// alone — one lock, whoever asks; a thread's own process lock is not taken, so the order
    /// "a leader's before its thread's" is never met here. A process whose exit is claimed has
    /// no table any more: its threads still running elsewhere find an empty one that takes
    /// nothing (`CapTable::grow`).
    pub fn caps(&self) -> Caps<'_> {
        let leader = get(self.process_pid()).unwrap_or(self);
        Caps(leader.process.lock())
    }

    /// Whether the task lives: born, and its exit not claimed.
    pub fn is_live(&self) -> bool {
        self.process().life.is_live()
    }

    /// Its parent, until its release.
    pub fn parent(&self) -> Option<Pid> {
        self.process().life.parent().map(Pid::from_raw)
    }

    /// ADR-0082: the leader of the process it is a thread of; `None`: it is the leader.
    pub fn leader(&self) -> Option<Pid> {
        self.process().life.leader().map(Pid::from_raw)
    }

    /// Its children, copied in one hold.
    pub fn children(&self) -> Vec<Pid> {
        self.copy_list(Life::children)
    }

    /// A leader's threads as they joined, copied in one hold.
    pub fn threads(&self) -> Vec<Pid> {
        self.copy_list(Life::threads)
    }

    /// A list of its lifecycle, copied in one hold: the room is made outside it, and a list
    /// that grew meanwhile is looked at again.
    fn copy_list(&self, list: impl Fn(&Life) -> &[u32]) -> Vec<Pid> {
        let mut out = Vec::new();
        loop {
            let len = list(&self.process().life).len();
            out.reserve(len);
            let held = self.process();
            let now = list(&held.life);
            if now.len() <= out.capacity() {
                out.extend(now.iter().copied().map(Pid::from_raw));
                return out;
            }
        }
    }

    /// The space it owns, its release's to detach (the bootstrap task's, a kernel selftest's,
    /// after their `attach`: a spawn brings its own).
    pub fn set_address_space(&self, space: Option<AsHandle>) {
        self.process().life.estate.space = space;
    }

    /// ADR-0082: whether its parent may kill it (and the last resort take it).
    pub fn killable(&self) -> bool {
        self.process().life.estate.killable
    }

    /// ADR-0082: set once by the parent at `exec_vmo`.
    pub fn set_killable(&self, killable: bool) -> Result<(), Refused> {
        self.process().life.give(|estate| estate.killable = killable)
    }

    /// The endpoint its children's deaths are written to, if it bound one — held by the
    /// caller for its send, so the id is that endpoint's until then.
    pub fn exit_notify(&self) -> Option<PinnedEndpoint> {
        self.process().life.estate.exit_notify.clone()
    }

    /// Binds (or clears) its child-death endpoint; the pin this displaces goes after the hold.
    pub fn set_exit_notify(&self, mut endpoint: Option<PinnedEndpoint>) -> Result<(), Refused> {
        {
            let mut held = self.process();
            held.life.gift()?;
            core::mem::swap(&mut held.life.estate.exit_notify, &mut endpoint);
        }
        drop(endpoint);
        Ok(())
    }

    /// Records the frame-pool blocks backing its image (`exec`). Refused for a task that is not
    /// live: the blocks stay the caller's.
    pub fn set_image_allocs(&self, allocs: ImageAllocs) -> Result<(), Refused> {
        self.process().life.give(|estate| estate.image_allocs = allocs)
    }

    /// The slot that seeded its bootstrap endpoint, if any.
    pub fn bootstrap_slot(&self) -> Option<usize> {
        self.process().life.estate.bootstrap_slot
    }
}
