// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the process model — a process is its address space (TASK-0333 6d, ADR-0082,
//! RFC-0111). The task that created the space is its leader; a task spawned INTO the parent's
//! own space is a thread of it, in the leader's thread list. The parent controls the whole
//! process: `task_suspend` freezes leader and threads, `task_resume` thaws them, `task_kill`
//! ends them, and the leader's own exit takes its threads (`syscall::api::process_kill`).
//!
//! A frozen task is suspended with `frozen` set (`Thread`): never enqueued, never dispatched, a
//! wake only clears its block. An order for a task running on ANOTHER hart is a `Pending` mark
//! plus a resched IPI; that hart executes it at its next trap entry (`trap::pending`), the way
//! a signal is delivered on the return to user mode. Nothing here waits.
//!
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `KSELFTEST: task freeze ok`, `KSELFTEST: process exit takes threads ok`;
//!   `syscall/api/tests_process.rs` (the refusals); the freeze a newborn inherits in
//!   `task::life` (host)
//! INVARIANTS: a process's members are read from its leader's list in one hold of its lock and
//!   worked through outside it

use super::affinity::clamp_home_to_affinity;
use super::{Pending, Pid, ResumeOutcome, Scheduler, TaskTable};
use crate::sched::record::Record;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Who starts a task (`TaskTable::resume_task`), read again in the hold that starts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Its parent `by`, by `task_resume` of a process: started if it was not, and thawed.
    Child { by: Pid },
    /// A thaw of the process `of` leads reaches it as a member: frozen no more — but one its
    /// spawner has not started stays for that start.
    Member { of: Pid },
    /// Its spawner `by` starts a thread of its own process; in a frozen process the thaw
    /// queues it.
    Thread { by: Pid },
}

/// Whether `pid` is, in this hold of its process lock, a live task of the process `leader`
/// leads: the leader, or a thread of it. A list of a process's tasks is a copy — one of them
/// may have exited and been reaped since (an exit and a reap take no kernel lock, TASK-0330
/// P10) — so whoever acts on a listed pid asks this in the hold that acts. A reaped pid is not
/// handed out again today (`task::pids`); the rule does not lean on that.
pub(crate) fn member(held: &crate::sched::record::Process, pid: Pid, leader: Pid) -> bool {
    held.life.is_live() && (pid == leader || held.life.leader() == Some(leader.as_raw()))
}

/// What a freeze order did: how many tasks parked here, how many were handed to their hart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FreezeOutcome {
    pub frozen: usize,
    pub deferred: usize,
}

/// Dispatches of a frozen task — the invariant's counter (zero is the proof).
static FROZEN_RAN: AtomicUsize = AtomicUsize::new(0);
/// The freeze proof line is emitted once per boot.
static FREEZE_PROVEN: AtomicBool = AtomicBool::new(false);

/// The monotonic clock in nanoseconds (the freeze's duration in the proof line).
fn now_ns() -> u64 {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        crate::hal::platform::ticks_to_ns(riscv::register::time::read() as u64)
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    {
        0
    }
}

/// Called by `set_current` with a frozen task: the invariant "a frozen task never runs" broke.
pub(super) fn note_frozen_ran(pid: Pid) {
    if FROZEN_RAN.fetch_add(1, Ordering::Relaxed) < 4 {
        log_error!(target: "task", "TASK: frozen task dispatched pid={}", pid.as_raw());
    }
}

impl TaskTable {
    /// Whether `pid` is a live child of the process `parent` — a child process, or a thread of
    /// `parent` itself (ADR-0105: the process is the parent of both).
    pub fn is_live_child_of(&self, pid: Pid, parent: Pid) -> bool {
        pid != parent
            && self.task(pid).is_some_and(|t| t.process().life.authority(parent.as_raw()).is_ok())
    }

    /// Whether `pid` is a live child PROCESS of the process `parent` (the authority check of
    /// every process order): an order names a process, never a thread of the caller's own —
    /// which would freeze, squeeze or end the process that asks.
    pub fn is_live_child_process_of(&self, pid: Pid, parent: Pid) -> bool {
        self.task(pid).is_some_and(|t| t.process_pid() == pid) && self.is_live_child_of(pid, parent)
    }

    /// Whether every live task of `pid`'s process is frozen and off every hart — parked, so a
    /// squeeze may take its pages (ADR-0087). A freeze still on its way to another hart
    /// (`Pending::Freeze`) is not parked yet.
    pub fn process_parked(&self, pid: Pid, scheduler: &Scheduler) -> bool {
        self.process_of(pid).into_iter().all(|pid| {
            self.task(pid).is_some_and(|t| {
                t.is_parked() && t.pending().is_none() && scheduler.running_on(pid).is_none()
            })
        })
    }

    /// Whether a capability to the VMO `id` is held outside `pid`'s process — by another task,
    /// or travelling in a message: its memory is then not that process's alone (ADR-0087). The
    /// object counts every capability held to it (RFC-0102); what the process's one table
    /// holds (ADR-0105) is its own.
    pub fn vmo_named_outside(&self, pid: Pid, id: u32) -> bool {
        let own = self.caps_of(pid).map_or(0, |caps| caps.vmo_ref_count(id));
        crate::mm::vmo::held(id) > own
    }

    /// The leader of the process `pid` is a task of: itself, unless it is a thread.
    fn leader_of(&self, pid: Pid) -> Option<(Pid, &'static Record)> {
        let leader = self.task(pid)?.process_pid();
        Some((leader, self.task(leader)?))
    }

    /// The live tasks of `pid`'s process: its leader, the leader's threads as they joined, and
    /// — last — `pid`, asked for whether it lives or not.
    pub fn process_of(&self, pid: Pid) -> Vec<Pid> {
        let mut members = Vec::new();
        if let Some((leader, rec)) = self.leader_of(pid) {
            if rec.is_live() {
                members.push(leader);
            }
            members.extend(rec.threads());
        }
        members.retain(|member| *member != pid);
        members.push(pid);
        members
    }

    /// Says whether `pid`'s process is frozen: the flag a thread that joins from now on reads
    /// in its leader's hold — and, in that hold, the mark on the process's receive endpoints
    /// (a send that would park on a frozen one is refused): once, a process has one table
    /// (ADR-0105). Refused — nothing is marked — for a process that is not `by`'s live child
    /// in this hold, and by a dying leader: its threads are killed.
    fn set_process_frozen(
        &self,
        pid: Pid,
        frozen: bool,
        by: Pid,
        router: &crate::ipc::Router,
    ) -> bool {
        let Some((_, leader)) = self.leader_of(pid) else { return false };
        let mut held = leader.process();
        if held.life.authority(by.as_raw()).and_then(|()| held.life.set_frozen(frozen)).is_err() {
            return false;
        }
        let recv = crate::cap::Rights::RECV;
        held.caps.each_endpoint_with(recv, |id| router.set_endpoint_frozen(id, frozen));
        true
    }

    /// Leaves an order for a task running on another hart — and wakes it: a task that is
    /// going to sleep in a syscall off the kernel lock (TASK-0330 P2) either reads the order
    /// after its `prepare`, or finds this wake at its commit (or after it) and traps again.
    pub fn mark_pending(&mut self, pid: Pid, order: Pending, scheduler: &mut Scheduler) {
        let Some(rec) = self.task(pid) else { return };
        // One AMO beside whatever is there: a kill is never lost to a freeze, nor downgraded.
        rec.orders().leave(order);
        if rec.thread().wait != crate::sync::wait_word::Wait::Running {
            let _ = super::wake::wake(pid, scheduler);
        }
    }

    /// Takes the current task's pending order, if any (the trap entry's question).
    pub fn take_pending(&mut self, pid: Pid) -> Option<Pending> {
        self.task(pid).and_then(|task| task.orders().take())
    }

    /// Records how many threads a leader's exit took (the reap's proof line).
    pub fn note_threads_taken(&mut self, pid: Pid, taken: usize) {
        if let Some(task) = self.task(pid) {
            task.process().life.estate.threads_taken = taken.min(u8::MAX as usize) as u8;
        }
    }

    /// Takes `pid` out of the order for an order another task gives it (a kill, a freeze) — or
    /// names the hart, other than this one, that runs it. `None`: it is parked — off every
    /// queue and running nowhere. A wake takes the thread's lock, not the kernel's (TASK-0330
    /// P2), so a thread found off the order is marked `frozen` in the look that found it: a
    /// wake from then on only ends its block, and nobody starts a task that is being reaped or
    /// frozen. A queued task leaves its queue under that hart's queue lock (TASK-0363 P2 S3)
    /// and is found free at the next look, as is one that blocked since the last.
    pub(crate) fn park(pid: Pid, scheduler: &mut Scheduler) -> Option<crate::types::CpuId> {
        /// Looks a consistent owner word never needs; past them the task counts as parked.
        const LOOKS: usize = 64;
        let rec = crate::sched::record::get(pid)?;
        for _ in 0..LOOKS {
            {
                let mut thread = rec.thread();
                if rec.is_free() {
                    thread.frozen = true;
                    return None;
                }
            }
            if let crate::sched::Withdrawn::Running(cpu) = scheduler.withdraw(pid) {
                return Some(cpu).filter(|cpu| *cpu != crate::smp::cpu_current_id());
            }
        }
        rec.thread().frozen = true;
        None
    }

    /// Freezes the process `target` — a live child of the process `by` — leads: the leader and
    /// every thread. A task running on another hart gets a `Pending::Freeze` and a resched IPI.
    /// The process's receive endpoints are marked frozen in `router` (a send that would park
    /// on them is refused).
    pub fn freeze_process(
        &mut self,
        target: Pid,
        by: Pid,
        scheduler: &mut Scheduler,
        router: &crate::ipc::Router,
    ) -> FreezeOutcome {
        let mut out = FreezeOutcome::default();
        let Some((leader, _)) = self.leader_of(target) else { return out };
        if !self.set_process_frozen(target, true, by, router) {
            return out;
        }
        for pid in self.process_of(target) {
            let Some(task) = self.task(pid) else { continue };
            // One hold of the task's process lock, its thread's under it: still this process's
            // task, and — no hart runs it — parked for good: out of every run queue, a block
            // it holds kept (its wake only ends it).
            let running = {
                let mut held = task.process();
                if !member(&held, pid, leader) || task.pending() == Some(Pending::Kill) {
                    continue;
                }
                if task.is_frozen() {
                    continue;
                }
                let running = Self::park(pid, scheduler);
                if running.is_none() {
                    held.life.estate.frozen_at = now_ns();
                    {
                        let mut thread = task.thread();
                        (thread.suspended, thread.frozen) = (true, true);
                    }
                    scheduler.purge(pid);
                }
                running
            };
            match running {
                // The order and its wake outside the hold; a stray order is void by its
                // executor's own look (`freeze_current`).
                Some(cpu) => {
                    self.mark_pending(pid, Pending::Freeze, scheduler);
                    let _ = crate::smp::request_resched(cpu);
                    out.deferred += 1;
                }
                None => out.frozen += 1,
            }
        }
        out
    }

    /// A pending freeze arrived at its hart: the current task parks (the trap re-executes on
    /// thaw, like `Reschedule`) — if its process is still frozen. The order's take and this
    /// park are two steps, and a thaw between them found nothing to start: so the look is
    /// under the leader's lock, in the hold that parks. `false`: thawed, the task runs on.
    /// `left` runs in the thread's hold once the record is free — where a hart under no kernel
    /// lock leaves the task's address space, before a thaw or a kill can find it parked.
    pub fn freeze_current(&mut self, scheduler: &mut Scheduler, left: impl FnOnce()) -> bool {
        let pid = self.current_pid();
        let (Some(rec), Some((_, leader))) = (self.task(pid), self.leader_of(pid)) else {
            return false;
        };
        rec.process().life.estate.frozen_at = now_ns();
        let held = leader.process();
        if !held.life.process_frozen() {
            return false;
        }
        let mut thread = rec.thread();
        (thread.suspended, thread.frozen) = (true, true);
        scheduler.purge(pid);
        scheduler.finish_current();
        left();
        true
    }

    /// Thaws the process `target` — a live child of the process `by` — leads: the leader and
    /// every thread, the process's receive endpoints unmarked. Returns how many tasks were
    /// resumed.
    pub fn thaw_process(
        &mut self,
        target: Pid,
        by: Pid,
        scheduler: &mut Scheduler,
        router: &crate::ipc::Router,
    ) -> Result<usize, ResumeOutcome> {
        // A thread of the caller's own process is started, alone: whether that process is
        // frozen is its parent's to say, never one of its own threads'.
        if self.task(target).is_some_and(|task| task.process_pid() != target) {
            return match self.resume_task(target, Start::Thread { by }, scheduler) {
                ResumeOutcome::Resumed => Ok(1),
                refused => Err(refused),
            };
        }
        if !self.set_process_frozen(target, false, by, router) {
            return Err(ResumeOutcome::TaskNotFound);
        }
        let mut resumed = 0usize;
        for pid in self.process_of(target) {
            let start =
                if pid == target { Start::Child { by } } else { Start::Member { of: target } };
            match self.resume_task(pid, start, scheduler) {
                ResumeOutcome::Resumed => resumed += 1,
                ResumeOutcome::NotSuspended | ResumeOutcome::TaskNotFound => {}
                ResumeOutcome::EnqueueRejected => return Err(ResumeOutcome::EnqueueRejected),
            }
        }
        if resumed == 0 {
            return Err(ResumeOutcome::NotSuspended);
        }
        Ok(resumed)
    }

    /// Transitions a suspended task to Running and enqueues it (unless it is still blocked: its
    /// wake enqueues it). Idempotent: if already Running, returns NotSuspended. A pending
    /// freeze that never reached its hart is withdrawn here.
    pub fn resume_task(
        &mut self,
        pid: Pid,
        start: Start,
        scheduler: &mut Scheduler,
    ) -> ResumeOutcome {
        let Some(rec) = self.task(pid) else {
            return ResumeOutcome::TaskNotFound;
        };
        // A start reads the task `Live` — and its starter's — under its process lock, around
        // its thread hold: a kill claims in a hold of that lock, so nothing starts a task a
        // funnel has; and a task that is no longer the caller's, or the process's, since the
        // caller's look (an exit and a reap take no kernel lock) is not started or thawed.
        let held = rec.process();
        let (owned, thaws, starts) = match start {
            Start::Child { by } => (held.life.authority(by.as_raw()).is_ok(), true, true),
            Start::Member { of } => (member(&held, pid, of), true, false),
            Start::Thread { by } => (held.life.authority(by.as_raw()).is_ok(), false, true),
        };
        if !owned {
            return ResumeOutcome::TaskNotFound;
        }
        // One AMO: a freeze alone is withdrawn; a kill left beside it stays. (The process's
        // endpoints were unmarked by the thaw that reaches this member, `set_process_frozen`.)
        if thaws && rec.orders().withdraw_freeze() {
            return ResumeOutcome::Resumed;
        }
        let frozen_at = held.life.estate.frozen_at;
        // One hold of the thread lock (ADR-0102): thawed, and either still waiting — its wake
        // enqueues it — or enqueued here; a wake cannot fall between the two.
        let mut thread = rec.thread();
        if starts {
            thread.unstarted = false;
        }
        let was_frozen = thread.frozen;
        if thaws {
            thread.frozen = false;
        }
        if thread.frozen {
            // Started in a frozen process: the thaw queues it.
            return ResumeOutcome::Resumed;
        }
        if thread.unstarted || !thread.suspended {
            return ResumeOutcome::NotSuspended;
        }
        thread.suspended = false;
        let mut kick = None;
        if !thread.is_blocked() {
            // A4/B: keep resume consistent with home CPU, affinity and online set.
            let home_cpu =
                clamp_home_to_affinity(rec.affinity(), rec.home(), crate::smp::cpu_online());
            if let crate::sched::EnqueueOutcome::Rejected(_) =
                scheduler.enqueue_on_cpu(home_cpu, pid, thread.qos)
            {
                thread.frozen = was_frozen;
                thread.suspended = true;
                return ResumeOutcome::EnqueueRejected;
            }
            kick = Some(home_cpu).filter(|cpu| *cpu != crate::smp::cpu_current_id());
        }
        drop(thread);
        drop(held);
        if was_frozen {
            prove_freeze(pid, frozen_at);
        }
        if let Some(cpu) = kick {
            let _ = crate::smp::request_resched(cpu);
        }
        ResumeOutcome::Resumed
    }
}

/// The first thaw of a frozen task is the freeze proof: it was parked for `frozen_ns` and no
/// hart dispatched a frozen task meanwhile.
fn prove_freeze(pid: Pid, frozen_at: u64) {
    if FREEZE_PROVEN.swap(true, Ordering::AcqRel) {
        return;
    }
    let ran = FROZEN_RAN.load(Ordering::Relaxed);
    let frozen_ns = now_ns().saturating_sub(frozen_at);
    if ran == 0 {
        log_info!(
            target: "task",
            "KSELFTEST: task freeze ok (pid={} resumed=1 frozen_ns={} ran=0)",
            pid.as_raw(),
            frozen_ns
        );
    } else {
        log_error!(
            target: "task",
            "KSELFTEST: task freeze FAIL (pid={} ran={})",
            pid.as_raw(),
            ran
        );
    }
}
