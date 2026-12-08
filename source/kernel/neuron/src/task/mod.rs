// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Task table and lifecycle helpers for the NEURON kernel
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU smoke + kernel selftests (spawn/exit/wait); the lifecycle rule in
//!   `task::life` (host)
//! PUBLIC API: TaskTable (spawn/exit/wait), Pid
//! DEPENDS_ON: ipc::Router, mm::AddressSpaceManager, sched::{Scheduler, record}, types::Pid
//! INVARIANTS: Kernel text entry validation; guard-paged user stacks; capability rights
//!   respected; a task is its scheduling record (TASK-0330 P10): what the table answers is
//!   copied out of the record's words and short holds of its locks
//! ADR: docs/adr/0001-runtime-roles-and-boundaries.md

extern crate alloc;

pub use crate::image_allocs::ImageAllocs;
use core::marker::PhantomData;

use crate::{
    cap::CapTable,
    sched::{
        record::{self, Record},
        QosClass, Scheduler,
    },
    trap::TrapFrame,
};

pub use crate::types::Pid;

/// A task's capability table under its process lock (RFC-0102 rank 2), in its scheduling record.
pub type Caps = crate::sched::record::Caps<'static>;

mod block_reason;
pub use block_reason::BlockReason;

#[must_use = "wake outcomes must be handled explicitly"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    TaskNotFound,
    TaskNotBlocked,
    Woken,
    WokenNoopSelftest,
    EnqueueRejected,
}

#[must_use = "resume outcomes must be handled explicitly"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeOutcome {
    TaskNotFound,
    NotSuspended,
    Resumed,
    EnqueueRejected,
}

/// Errors returned when waiting for child processes.
#[must_use = "wait errors must be handled explicitly"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitError {
    /// Current task has no children to reap.
    NoChildren,
    /// Requested PID is not a child of the current task.
    NoSuchPid,
    /// Wait argument is not valid (for example, waiting on self).
    InvalidTarget,
    /// Target child exists but has not exited yet.
    WouldBlock,
}

mod affinity;
/// TASK-0054C P4a: the state that lets `ipc_call` be committed and finished by its peer.
pub mod completion;
/// A task's exit in its record: the claim, the thread state after it, the publish.
pub mod exit;
mod exit_reason;
mod init_caps;
pub use affinity::{admit_affinity, clamp_home_to_affinity};
pub use exit_reason::ExitReason;

/// ADR-0082: the process model — freeze, thaw, the orders a hart executes at its trap entry.
pub mod process;
mod spawn;
mod spawn_error;
mod stack_pool;
/// A thread's birth on a stack the kernel made (RFC-0124 §4).
mod thread;
pub use thread::ThreadStart;
mod transfer;
/// Waking a blocked task (TASK-0054C P4c-2: the runqueue half is measured here).
pub mod wake;
pub use self::{life::Pending, wake::set_current_here};
pub use crate::life;
pub use spawn_error::SpawnError;
pub use transfer::TransferError;
/// The reap: the parent's `wait` and the release of a thread whose process is gone.
mod reap;

/// Minimal guard metadata used by the trap handler to attribute user page faults.
///
/// This is *diagnostic only* and must not be relied upon for correctness/security decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserGuardInfo {
    /// Base VA of the stack guard page (unmapped).
    pub stack_guard_va: usize,
    /// Base VA of the bootstrap-info guard page (unmapped).
    pub info_guard_va: Option<usize>,
}

impl UserGuardInfo {
    /// The guard page a fault at `stval` hit, as the fault line names it: any address in the
    /// page — a frame pushed past the stack's end lands somewhere in it, not on its base.
    pub fn tag(&self, stval: usize) -> Option<&'static str> {
        let page = stval & !(crate::mm::PAGE_SIZE - 1);
        if page == self.stack_guard_va {
            Some("STACK")
        } else if self.info_guard_va == Some(page) {
            Some("BOOTINFO")
        } else {
            None
        }
    }
}

/// The tasks, as a facade over their scheduling records (TASK-0330 P10: a task is its record).
/// It holds nothing: a lookup is the record's address and its `born` word, every answer a word
/// or a short hold of one of the record's locks, copied out. Not `Send`/`Sync`: a facade is
/// made where it is used (`TaskTable::facade`), never shared between harts.
pub struct TaskTable {
    _not_send_sync: PhantomData<*mut ()>,
}
static_assertions::assert_not_impl_any!(TaskTable: Send, Sync);

impl TaskTable {
    /// The facade, seeded with the bootstrap task (PID 0) — once, at boot.
    pub fn new() -> Self {
        // CRITICAL: PID 0 is not a real user task. Ensure it is marked as S-mode (SPP=1) so the
        // idle loop never attempts to context-switch into it as a userspace process.
        const SSTATUS_SPIE: usize = 1 << 5;
        const SSTATUS_SPP: usize = 1 << 8;
        const SSTATUS_SUM: usize = 1 << 18;
        let zero_frame =
            TrapFrame { sstatus: SSTATUS_SPP | SSTATUS_SPIE | SSTATUS_SUM, ..TrapFrame::EMPTY };
        let caps = CapTable::new_for(Pid::KERNEL.as_raw());
        let rec = record::bootstrap(zero_frame);
        rec.start(QosClass::PerfBurst, crate::types::CpuId::BOOT, crate::topology::runs(), false);
        {
            let mut held = rec.process();
            held.caps = caps;
            let _ = held.life.first();
            rec.set_born();
        }
        Self { _not_send_sync: PhantomData }
    }

    /// The facade for a path that takes no kernel lock (TASK-0330 P10): it holds nothing, and
    /// every answer is a record's — an exit, a kill, a wait and an order run with this one.
    pub fn facade() -> Self {
        Self { _not_send_sync: PhantomData }
    }

    /// Returns the PID of the task currently running on THIS hart (A3: each hart's syscall path
    /// sees ITS task; per hart in `sched`, outside this table, so the dispatch sets it without
    /// a lock — TASK-0363 P2 S3).
    pub fn current_pid(&self) -> Pid {
        crate::sched::runs_here()
    }

    /// Changes the task currently running on THIS hart.
    #[track_caller]
    pub fn set_current(&mut self, pid: Pid) {
        set_current_here(pid);
    }

    /// Returns the kernel-derived service identity for the currently running task.
    pub fn current_service_id(&self) -> u64 {
        self.current_task().service_id()
    }

    /// Every task — live, dying or a tombstone — in pid order (a diagnostic walk).
    pub fn all(&self) -> impl Iterator<Item = (Pid, &'static Record)> {
        record::born()
    }

    /// The bootstrap task (PID 0).
    pub fn bootstrap(&self) -> &'static Record {
        self.task(Pid::KERNEL).expect("pid 0 is born with the facade")
    }

    /// The task running on this hart (its own scheduler loop's: PID 0).
    pub fn current_task(&self) -> &'static Record {
        // A task runs on a hart only after its spawn claimed its record.
        record::get(self.current_pid()).expect("the running task has a record")
    }

    /// The process the task running on this hart is a task of (ADR-0105): the principal — the
    /// owner of what the task creates, the parent of what it spawns, whose children it orders
    /// and waits for. Its own pid unless it is a thread.
    pub fn current_process(&self) -> Pid {
        self.current_task().process_pid()
    }

    /// The record of that process (its leader's): where the estate a process has one of lives.
    pub fn current_process_task(&self) -> &'static Record {
        record::get(self.current_process()).unwrap_or_else(|| self.current_task())
    }

    /// The task `pid`, if a task ever had it: a lookup is a load. Whether it lives, and whose
    /// child it is, is a look under its process lock.
    pub fn task(&self, pid: Pid) -> Option<&'static Record> {
        record::get(pid).filter(|rec| rec.is_born())
    }

    /// Returns the capability table of the current task.
    pub fn current_caps_mut(&mut self) -> Caps {
        self.current_task().caps()
    }

    /// The capability table of `pid` under its process lock, to read.
    pub fn caps_of(&self, pid: Pid) -> Option<Caps> {
        self.task(pid).map(Record::caps)
    }

    /// The capability table of `pid` under its process lock.
    pub fn caps_of_mut(&mut self, pid: Pid) -> Option<Caps> {
        self.caps_of(pid)
    }

    /// Hands `pid` the frame-pool blocks backing its process image (`exec`), leaving `allocs`
    /// empty. `false`: a task that is not live took nothing — the blocks stay the caller's.
    pub fn set_image_allocs(&mut self, pid: Pid, allocs: &mut ImageAllocs) -> bool {
        let given = self.task(pid).is_some_and(|task| task.set_image_allocs(*allocs).is_ok());
        if given {
            *allocs = ImageAllocs::new();
        }
        given
    }

    /// Explicit migration (A8 work stealing, a pin): rebinds a task's home CPU; the device
    /// lines it bound follow it (RFC-0118).
    pub fn set_home_cpu(&mut self, pid: Pid, cpu: crate::types::CpuId) {
        if let Some(task) = self.task(pid) {
            task.set_home(cpu);
            crate::irq::rehome(pid);
        }
    }
}

#[cfg(all(test, target_arch = "riscv64", target_os = "none"))]
mod tests;
