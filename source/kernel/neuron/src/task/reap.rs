// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: reaping a dead task — the parent's `wait` and the kernel's own reap of a thread
//! whose process is gone (TASK-0333 6d, ADR-0082). Split out of `task/mod.rs` at its
//! structure-gate ceiling when the process model gained threads that die with their leader.
//!
//! The exit is read and the estate taken in one hold — the parent's lock and the child's for a
//! `wait` (`Life::reap`), the thread's own for one nobody waits for. The one release path is
//! [`TaskTable::release`], outside every lock: the address space detached and destroyed when
//! this task was its last owner, the orphaned objects reclaimed.
//!
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rule in `task::life` (host); `KSELFTEST: task exit releases ok`,
//!   `KSELFTEST: process exit takes threads ok`

use super::life::Refused;
use super::{BlockReason, ExitReason, Pid, Scheduler, TaskTable, WaitError, WakeOutcome};
use crate::cap::CapTable;
use crate::mm::{AddressSpaceError, AddressSpaceManager, AsHandle};
use crate::sched::record::{self, Life, Process, Record};
use crate::trap::TrapFrame;
use alloc::vec::Vec;

/// What a dead task leaves to its release.
struct Left {
    caps: CapTable,
    space: Option<AsHandle>,
    /// The objects the task named at its exit; its release adds the ones its space maps.
    orphans: Vec<u32>,
    threads_taken: u8,
    /// A thread's stack in its process's space (RFC-0124 §4): given back before the detach.
    stack: Option<(usize, usize)>,
}

impl Left {
    /// Takes it out of a released task's lock content.
    fn take(held: &mut Process) -> Self {
        let estate = &mut held.life.estate;
        estate.bootstrap_slot = None;
        Self {
            space: estate.space.take(),
            orphans: core::mem::take(&mut estate.orphan_vmos),
            threads_taken: estate.threads_taken,
            stack: estate.stack.take(),
            caps: core::mem::replace(&mut held.caps, CapTable::empty()),
        }
    }
}

impl TaskTable {
    /// Wakes `parent` if it waits for its child `child` — blocked in `wait`, or between that
    /// wait's two steps: it prepared before it scanned its children, so a zombie published
    /// after its scan finds the wait here (ADR-0102). A wake that meets another wait of the
    /// parent's is one it looks again after.
    ///
    /// ADR-0105: the parent is a process — whichever of its threads waits is woken.
    pub fn wake_parent_waiter(&mut self, parent: Pid, child: Pid, scheduler: &mut Scheduler) {
        for waiter in self.process_of(parent) {
            let Some(task) = self.task(waiter) else { continue };
            let Some(BlockReason::WaitChild { target }) = task.wait_reason() else { continue };
            if target.is_none() || target == Some(child) {
                match self.wake(waiter, scheduler) {
                    WakeOutcome::Woken
                    | WakeOutcome::WokenNoopSelftest
                    | WakeOutcome::TaskNotBlocked
                    | WakeOutcome::TaskNotFound
                    | WakeOutcome::EnqueueRejected => {}
                }
            }
        }
    }

    /// A claimed task's children (the list its claim took) are nobody's from here on: a zombie
    /// among them is released now, one that still runs by its own publish (`Life::disown`).
    /// Each in a hold of its own lock — the parent's is not held.
    pub(crate) fn disown_children(
        &mut self,
        parent: Pid,
        children: &[u32],
        address_spaces: &AddressSpaceManager,
    ) {
        for &child in children {
            let pid = Pid::from_raw(child);
            let Some(rec) = record::get(pid) else { continue };
            let left = {
                let mut held = rec.process();
                held.life.disown(parent.as_raw()).then(|| Left::take(&mut held))
            };
            if let Some(left) = left {
                self.release(pid, rec, left, address_spaces);
            }
        }
    }

    /// Attempts to reap a zombie child of the current task's process (ADR-0105): a child
    /// process, or a thread of the process itself — the join. Any thread of the process reaps;
    /// a thread of another process is nobody's child here (`NoSuchPid`).
    pub fn reap_child(
        &mut self,
        target: Option<Pid>,
        address_spaces: &AddressSpaceManager,
    ) -> Result<(Pid, i32, ExitReason), WaitError> {
        let me = self.current_pid();
        let parent = self.current_task().process_pid();
        // A thread that waits for itself would wait for good.
        if target == Some(me) {
            return Err(WaitError::InvalidTarget);
        }
        // The list in one hold of the parent's lock, each child in one of its own: the parent's
        // hold does not grow with its children (execd's are the open windows). The reap below
        // reads the pick again in the parent's hold and the child's.
        let children = record::get(parent).ok_or(WaitError::NoChildren)?.children();
        if children.is_empty() {
            return Err(WaitError::NoChildren);
        }
        let picked = match target {
            Some(pid) if pid == parent => return Err(WaitError::InvalidTarget),
            Some(pid) if !children.contains(&pid) => return Err(WaitError::NoSuchPid),
            Some(pid) => pid,
            None => {
                let exited = |pid: &Pid| {
                    record::get(*pid).is_some_and(|rec| rec.process().life.exit().is_some())
                };
                children.into_iter().find(exited).ok_or(WaitError::WouldBlock)?
            }
        };
        let (status, reason) =
            self.reap_zombie(parent, picked, address_spaces).map_err(|refused| match refused {
                Refused::NotZombie => WaitError::WouldBlock,
                _ => WaitError::NoSuchPid,
            })?;
        Ok((picked, status, reason))
    }

    /// Reaps `parent`'s zombie child `pid`: its exit is read once, it leaves the parent's list,
    /// and what it left is released.
    pub(super) fn reap_zombie(
        &mut self,
        parent: Pid,
        pid: Pid,
        address_spaces: &AddressSpaceManager,
    ) -> Result<(i32, ExitReason), Refused> {
        let mother = record::get(parent).ok_or(Refused::NotYours)?;
        let rec = record::get(pid).ok_or(Refused::NotYours)?;
        if pid <= parent {
            return Err(Refused::Order);
        }
        let (exit, left) = {
            let mut mother = mother.process();
            let mut held = rec.process();
            let (by, of) = (parent.as_raw(), pid.as_raw());
            let exit = Life::reap(&mut mother.life, by, &mut held.life, of)?;
            (exit, Left::take(&mut held))
        };
        self.release(pid, rec, left, address_spaces);
        Ok(exit)
    }

    /// Releases a task that was published released — a thread whose leader is gone, a child
    /// whose parent died first: nobody will wait for it.
    pub(crate) fn release_orphan(&mut self, pid: Pid, address_spaces: &AddressSpaceManager) {
        let Some(rec) = self.task(pid) else { return };
        let (parent, left) = {
            let mut held = rec.process();
            let Ok(parent) = held.life.orphan() else { return };
            (parent, Left::take(&mut held))
        };
        if let Some(parent) = parent.and_then(|parent| record::get(Pid::from_raw(parent))) {
            parent.process().life.forget(pid.as_raw());
        }
        self.release(pid, rec, left, address_spaces);
    }

    /// The release of a dead task: the table, the address space (detached; destroyed when this
    /// task was its last owner), the orphaned objects (RFC-0100 §1).
    ///
    /// TASK-0304 / TASK-0333 6d: a THREAD shares its space with the process leader and its
    /// siblings; `detach` releases this task's reference and `destroy` answers `InUse` while a
    /// co-owner lives — not an error, the space goes with the last owner.
    fn release(&self, pid: Pid, rec: &Record, left: Left, address_spaces: &AddressSpaceManager) {
        let Left { caps, space, mut orphans, threads_taken, stack } = left;
        drop(caps);
        record::note_released();
        *rec.frame_mut() = TrapFrame::default();
        // A thread's stack goes with the thread, not with the process: a process that starts
        // and joins threads all day holds the stacks of the living ones (RFC-0124 §4). In a
        // space this task is the last owner of, the destroy below takes it like every region.
        if let Some((space, stack)) = space.zip(stack) {
            super::thread::release_stack(address_spaces, space, stack);
        }
        // The objects the task named at its exit and the ones its space maps — freed below once
        // the space is gone, unless another table names them or another space still maps them.
        let mut freed = false;
        if let Some(handle) = space {
            // Read in steps, the space free while the list grows: the last owner's regions are
            // nobody's to change any more, and what a living sibling maps beside this read is
            // judged at its own unmap or at the last owner's release.
            crate::mm::usage::each_region(address_spaces, handle, Some(pid), |region| {
                if region.vmo != 0 && !orphans.contains(&region.vmo) {
                    orphans.push(region.vmo);
                }
            });
            if let Err(err) = address_spaces.detach(handle, pid) {
                log_error!(
                    target: "task",
                    "TASK: detach failed pid={} err={:?}",
                    pid.as_raw(),
                    err
                );
            }
            // A task released from its own exit (a thread that outlived its leader) is
            // still what its hart runs on: the hart leaves before the frames go.
            let kernel = record::get(Pid::KERNEL).and_then(Record::address_space);
            if let Some(kernel) = kernel {
                address_spaces.leave(handle, kernel);
            }
            match address_spaces.destroy(handle) {
                Ok(()) => freed = true,
                Err(AddressSpaceError::InUse) => {}
                // The space is kept, never freed under a hart: a leak is safe, the free is
                // not. FAIL-shaped — no path may leave a hart on a dead task's space.
                Err(AddressSpaceError::HeldByHart) => {
                    // Who holds it: the hart, the task that hart runs (0: its scheduler
                    // loop, on the space of a task it ran), and the hart reaping here.
                    let hart = address_spaces.hart_on(handle);
                    log_error!(
                        target: "task",
                        "KSELFTEST: address space free FAIL (pid={} hart={:?} still runs on it; runs={} reaper=cpu{})",
                        pid.as_raw(),
                        hart,
                        hart.map_or(0, |hart| crate::sched::runs_on(hart).as_raw()),
                        crate::smp::cpu_current_id().as_index()
                    );
                    // How that hart came to be there: where it last entered a space and
                    // where it last stopped running a task (`smp::trail`).
                    if let Some(trail) = hart.and_then(crate::smp::trail::of) {
                        log_error!(target: "task", "KINIT: space held by hart ({})", trail);
                    }
                }
                Err(err) => {
                    log_error!(
                        target: "task",
                        "TASK: destroy as failed pid={} err={:?}",
                        pid.as_raw(),
                        err
                    );
                }
            }
        }
        // TASK-0333 6d (ADR-0082): a process is its address space — the leader's exit took its
        // threads, and the space they shared is gone with the last of them. The proof line
        // names the process (the leader's pid, or a thread's that outlived the leader's reap).
        // Every one is printed (no burst gate): the ladder reads this line at a named place.
        if freed && threads_taken != 0 {
            log_info!(
                target: "task",
                "KSELFTEST: process exit takes threads ok (pid={} threads={} space=freed)",
                pid.as_raw(),
                threads_taken
            );
        }

        crate::mm::reclaim::orphans(&orphans, "reap");
        crate::mm::usage::report_growth(self, address_spaces);
    }
}
