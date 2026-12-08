// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a thread's birth (TASK-0364 P4, RFC-0124 §4, ADR-0105). A thread is a task of its
//! process: it runs in the process's address space on a stack the kernel made for it
//! (`mm::vm_ops::map_stack` — a guard page below, pages committed where they are touched), has
//! no capability table of its own, carries the process's name, and is the process's child — any
//! thread of the process joins it with `wait`. It starts at once (frozen, in a frozen process);
//! nothing is handed to it first, so there is no suspended start. Its registers at the first
//! instruction: `a0`/`a1` the two words its starter passed (the library's trampoline takes the
//! function and its argument in them), `sp` the stack's top, `gp` its starter's, `tp` and `ra`
//! zero — thread-local storage is the register, and the kernel reads nothing in it.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the rule in `task::life` (host: a thread's birth, its join of a dying
//!   process); `SELFTEST: thread tls ok`, `thread stack guard ok`, `thread join ok`
//! INVARIANTS: the stack handed in is the thread's from the call on — released here when the
//!   thread is not born, by its reap otherwise; a refused start leaves no task and no region

use super::process::Start;
use super::spawn::{Newborn, Taken, TASK_HEAP_COST};
use super::{clamp_home_to_affinity, Pid, ResumeOutcome, SpawnError, TaskTable, UserGuardInfo};
use crate::cap::CapTable;
use crate::mm::AddressSpaceManager;
use crate::sched::record::{self, Estate};
use crate::sched::{QosClass, Scheduler};
use crate::trap::TrapFrame;
use crate::types::VirtAddr;

/// What a thread starts with.
#[derive(Clone, Copy, Debug)]
pub struct ThreadStart {
    pub entry: VirtAddr,
    /// `a0` and `a1` at its first instruction.
    pub args: [usize; 2],
    /// Its starter's global pointer: one image, one `gp`.
    pub gp: usize,
    /// Its stack's region in the process's space: the guard page, the stack above it.
    pub stack: (usize, usize),
}

impl TaskTable {
    /// Starts a thread of `process` — the caller's process, whichever of its threads asks.
    /// The stack is the thread's from here on: released when this refuses.
    pub fn start_thread(
        &mut self,
        process: Pid,
        start: ThreadStart,
        scheduler: &mut Scheduler,
        spaces: &AddressSpaceManager,
    ) -> Result<Pid, SpawnError> {
        let pid = match self.bear_thread(process, start, spaces) {
            Ok(pid) => pid,
            // Born and undone: its release gave the stack back (`TaskTable::release`).
            Err(Unborn::Undone(refused)) => return Err(refused),
            Err(Unborn::Refused(refused)) => {
                let space = self.task(process).and_then(|leader| leader.address_space());
                if let Some(space) = space {
                    release_stack(spaces, space, start.stack);
                }
                return Err(refused);
            }
        };
        // It runs at once; in a frozen process the thaw queues it (`Start::Thread`).
        match self.resume_task(pid, Start::Thread { by: process }, scheduler) {
            ResumeOutcome::Resumed => Ok(pid),
            ResumeOutcome::EnqueueRejected => {
                self.unspawn(process, pid, spaces);
                Err(SpawnError::RunQueueFull)
            }
            // Killed with its process between its birth and its start: its funnel has it.
            ResumeOutcome::NotSuspended | ResumeOutcome::TaskNotFound => Ok(pid),
        }
    }

    /// The birth: the record, the frame, the space, then the one hold that makes it a task of
    /// the process and the join of its leader's list.
    fn bear_thread(
        &mut self,
        process: Pid,
        start: ThreadStart,
        spaces: &AddressSpaceManager,
    ) -> Result<Pid, Unborn> {
        let refused = Unborn::Refused;
        let leader = self.task(process).ok_or(refused(SpawnError::InvalidParent))?;
        let space = leader.address_space().ok_or(refused(SpawnError::InvalidParent))?;
        // ADR-0091: the task's heap is taken up front, above the reserve.
        if !crate::kheap::admits(TASK_HEAP_COST) {
            return Err(refused(SpawnError::OutOfMemory));
        }
        let taken = Taken::for_child_of(process).ok_or(refused(SpawnError::OutOfMemory))?;
        let pid = taken.pid;
        let rec = record::claim(pid, TrapFrame::default()).map_err(|none| refused(none.into()))?;

        const SSTATUS_SPIE: usize = 1 << 5;
        const SSTATUS_SUM: usize = 1 << 18;
        let (guard, len) = start.stack;
        let mut frame = TrapFrame { sepc: start.entry.raw(), ..TrapFrame::default() };
        // ra and tp are zero: a return from the entry is a fault, and the register is the
        // thread's to set.
        frame.x[2] = guard + len;
        frame.x[3] = start.gp;
        frame.x[10] = start.args[0];
        frame.x[11] = start.args[1];
        frame.sstatus |= SSTATUS_SPIE | SSTATUS_SUM;
        *rec.frame_mut() = frame;

        // Scheduling attributes are the process's; the kernel places it inside that set.
        let affinity = leader.affinity();
        let home = clamp_home_to_affinity(
            affinity,
            crate::smp::assign_spawn_cpu(),
            crate::smp::cpu_online(),
        );
        rec.start(QosClass::Normal, home, affinity, false);
        {
            let mut thread = rec.thread();
            (thread.suspended, thread.unstarted) = (true, true);
        }
        rec.set_shares(leader.shares());
        rec.set_trap_domain(leader.trap_domain());
        rec.set_user_guard_info(UserGuardInfo { stack_guard_va: guard, info_guard_va: None });
        spaces.attach(space, pid).map_err(|err| refused(err.into()))?;

        let estate = Estate { space: Some(space), stack: Some(start.stack), ..Estate::new() };
        let newborn = Newborn { parent: process, parent_rec: leader, pid, rec };
        match newborn.bear(CapTable::empty(), estate, true) {
            Ok(joins) => {
                taken.born();
                if let Some(Err(dying)) = joins.map(|leader| newborn.join(leader)) {
                    self.unspawn(process, pid, spaces);
                    return Err(Unborn::Undone(dying.into()));
                }
                Ok(pid)
            }
            Err(dying) => {
                let _ = spaces.detach(space, pid);
                Err(refused(dying.into()))
            }
        }
    }
}

/// A thread that was not started.
enum Unborn {
    /// Nothing of it is left but its stack, the caller's to release.
    Refused(SpawnError),
    /// It was born and undone again: its release gave the stack back.
    Undone(SpawnError),
}

/// Gives a thread's stack back: its region out of the space, its object judged.
pub(super) fn release_stack(
    spaces: &AddressSpaceManager,
    space: crate::mm::AsHandle,
    (va, len): (usize, usize),
) {
    if let Ok(object) = crate::mm::vm_ops::release_stack(spaces, space, va, len) {
        crate::mm::reclaim::judge(object, "thread");
    }
}
