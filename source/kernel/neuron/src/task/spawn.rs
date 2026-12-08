// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a task's birth (TASK-0330 P10). The child is built where nobody sees it — its record,
//! its table, its frame, its space — and born in one hold of its parent's process lock and its
//! own: listed by the parent, `Live`, findable. A thread then joins its leader's list. It is on no
//! queue: its parent resumes it. Split out of `task/mod.rs` by the structure ratchet.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the rule in `task::life` (host); QEMU spawn and exec selftests
//! INVARIANTS: kernel text entry validation; a refused spawn leaves nothing behind it and no
//!   child of its pid; the parent's lock is never taken with the child's held

use super::life::{pids::Pids, Refused};
use super::stack_pool::allocate_guarded_stack;
use super::{clamp_home_to_affinity, init_caps, ExitReason, Pid, SpawnError, TaskTable};
use crate::cap::{CapTable, CapabilityKind};
use crate::frames::Block;
use crate::ipc::Router;
use crate::mm::{AddressSpaceManager, AsHandle};
use crate::sched::record::{self, Estate, Life, Record};
use crate::sched::{QosClass, Scheduler};
use crate::sync::lock_rank::Class;
use crate::sync::ranked::RankedLock;
use crate::trap::TrapFrame;
use crate::types::{SlotIndex, VirtAddr};

/// Kernel heap a new task takes: its capability table (256 slots of ~32 B), its place in its
/// parent's and its leader's lists, a share of its record's block — rounded up (ADR-0091).
pub(super) const TASK_HEAP_COST: usize = 16 * 1024;

/// The pids (Decision 1, class Registry): held to take one or give one back, nothing under it.
static PIDS: RankedLock<Pids> = RankedLock::new(Class::Registry, Pids::new());

/// A pid taken for a spawn: given back unless its child is born. Dropped where the spawn holds
/// no process lock (a registry ranks below them).
pub(super) struct Taken {
    pub(super) pid: Pid,
    born: bool,
}

impl Taken {
    /// A pid for a child of `parent`; `None`: the pids are spent.
    pub(super) fn for_child_of(parent: Pid) -> Option<Self> {
        let pid = PIDS.lock().take(parent.as_raw())?;
        Some(Self { pid: Pid::from_raw(pid), born: false })
    }

    /// Its child is born: the pid is that task's for good.
    pub(super) fn born(mut self) {
        self.born = true;
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        if !self.born {
            PIDS.lock().give_back(self.pid.as_raw());
        }
    }
}

fn ensure_entry_in_kernel_text(
    entry: VirtAddr,
    address_space: Option<AsHandle>,
) -> Result<(), SpawnError> {
    // Skip validation for user-mode processes (when custom AS is provided)
    if address_space.is_some() {
        return Ok(());
    }

    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    {
        extern "C" {
            static __text_start: u8;
            static __text_end: u8;
        }
        let start = unsafe { &__text_start as *const u8 as usize };
        let end = unsafe { &__text_end as *const u8 as usize };
        let pc = entry.raw();
        if end <= start || pc < start || pc >= end {
            return Err(SpawnError::InvalidEntryPoint);
        }
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "none")))]
    let _ = entry;
    Ok(())
}

/// A task to be born: whose child, which record.
pub(super) struct Newborn<'a> {
    pub(super) parent: Pid,
    pub(super) parent_rec: &'a Record,
    pub(super) pid: Pid,
    pub(super) rec: &'a Record,
}

impl Newborn<'_> {
    /// The birth (`Life::birth`): the parent's hold, then the child's. The table and the estate
    /// enter the record with it; a refused birth drops them here, outside both. `thread`: the
    /// child is a thread of its parent's process — the answer names the leader it then joins.
    pub(super) fn bear(
        &self,
        caps: CapTable,
        estate: Estate,
        thread: bool,
    ) -> Result<Option<Pid>, Refused> {
        let mut parent = self.parent_rec.process();
        let mut child = self.rec.process();
        let (by, pid) = (self.parent.as_raw(), self.pid.as_raw());
        let leader = Life::birth(&mut parent.life, by, &mut child.life, pid, thread)?;
        child.caps = caps;
        child.life.estate = estate;
        let leader = leader.map(Pid::from_raw);
        // ADR-0105: its process, before anyone finds it — whose table its capabilities are in,
        // and whose name its messages carry (`exec` names a process before it has a thread).
        self.rec.set_process_pid(leader.unwrap_or(self.pid));
        if let Some(process) = leader.and_then(record::get) {
            self.rec.set_service_id(process.service_id());
        }
        self.rec.set_born();
        Ok(leader)
    }

    /// A newborn thread joins its process, its leader's lock held: listed, and born frozen if
    /// the process is (a thaw that follows finds it in the list and frozen).
    pub(super) fn join(&self, leader: Pid) -> Result<(), Refused> {
        let leader = record::get(leader).ok_or(Refused::NotLive)?;
        let mut held = leader.process();
        if Life::join(&mut held.life, self.pid.as_raw())? {
            self.rec.thread().frozen = true;
        }
        Ok(())
    }
}

/// The space a spawn made for its child, undone if the child is not born.
fn forget_space(spaces: &AddressSpaceManager, made: Option<(AsHandle, Block)>) {
    if let Some((handle, stack)) = made {
        let _ = spaces.destroy(handle);
        crate::mm::frame_pool::free(stack);
    }
}

impl TaskTable {
    /// Selftest helper: create a minimal task entry without allocating a new address space or stack.
    ///
    /// This is intentionally *not* a general spawn primitive; it exists so kernel selftests can
    /// exercise block/wake scheduling logic without perturbing memory pressure (e.g. exec PT_LOAD).
    pub fn selftest_create_dummy_task(&mut self, parent: Pid, scheduler: &mut Scheduler) -> Pid {
        self.selftest_dummy(parent, false, scheduler)
    }

    /// Selftest helper: a thread of the dummy task `of`'s process, born as `spawn` bears one —
    /// no table of its own, its process's name, listed by its leader (ADR-0105). Like every
    /// dummy it has no space and no frame to run.
    pub fn selftest_create_dummy_thread(&mut self, of: Pid, scheduler: &mut Scheduler) -> Pid {
        self.selftest_dummy(of, true, scheduler)
    }

    fn selftest_dummy(&mut self, parent: Pid, thread: bool, scheduler: &mut Scheduler) -> Pid {
        // ADR-0105: the process is the parent, as in `spawn`.
        let parent = self.task(parent).map_or(parent, Record::process_pid);
        let parent_rec = self.task(parent).expect("selftest_create_dummy_task: invalid parent");
        let taken = Taken::for_child_of(parent).expect("selftest_create_dummy_task: pids");
        let pid = taken.pid;
        let rec = record::claim(pid, TrapFrame::default()).expect("dummy record");
        // Selftest dummy tasks are used as bookkeeping endpoints for block/wake semantics.
        // They must never be scheduled to execute (their frame is intentionally minimal):
        // they start blocked, and only `wake()` enqueues one when a selftest needs it runnable.
        // A4 initial placement: deterministic round-robin across online CPUs, inside the mask
        // inherited from the parent (B).
        let affinity = parent_rec.affinity();
        let home = clamp_home_to_affinity(
            affinity,
            crate::smp::assign_spawn_cpu(),
            crate::smp::cpu_online(),
        );
        rec.start(QosClass::PerfBurst, home, affinity, true);
        rec.thread().dummy = true;
        rec.set_shares(parent_rec.shares());
        rec.set_trap_domain(parent_rec.trap_domain());
        let newborn = Newborn { parent, parent_rec, pid, rec };
        let caps = if thread { CapTable::empty() } else { CapTable::new_for(pid.as_raw()) };
        let born = newborn.bear(caps, Estate::new(), thread);
        assert!(born.is_ok(), "selftest_create_dummy_task: {:?}", born);
        taken.born();
        if let Ok(Some(leader)) = born {
            let joined = newborn.join(leader);
            assert!(joined.is_ok(), "selftest_create_dummy_thread: {:?}", joined);
        }
        // Do not enqueue by default: prevents accidental scheduling of a dummy task and
        // avoids stray runnable PIDs after kernel selftests.
        let _ = scheduler;
        pid
    }

    /// Spawns a child PROCESS: a task in a space of its own (`exec`'s, a kernel-side spawn's),
    /// with a table of its own seeded from its parent's bootstrap slot. It is on no queue
    /// (suspended): its parent resumes it. A thread is born by `start_thread` (`task/thread.rs`).
    #[inline(never)]
    pub fn spawn(
        &mut self,
        parent: Pid,
        entry_pc: VirtAddr,
        stack_sp: Option<VirtAddr>,
        address_space: Option<AsHandle>,
        global_pointer: usize,
        bootstrap_slot: SlotIndex,
        _scheduler: &mut Scheduler,
        _router: &Router,
        address_spaces: &AddressSpaceManager,
    ) -> Result<Pid, SpawnError> {
        // ADR-0105: the process is the parent — a thread that spawns does so for its leader, so
        // no child's parent ends with a worker thread.
        let parent = self.task(parent).ok_or(SpawnError::InvalidParent)?.process_pid();
        let parent_rec = self.task(parent).ok_or(SpawnError::InvalidParent)?;
        // ADR-0091: the task's heap is taken up front, above the reserve — a spawn that would
        // eat into it is refused here, never an allocation panic further down.
        if !crate::kheap::admits(TASK_HEAP_COST) {
            return Err(SpawnError::OutOfMemory);
        }

        ensure_entry_in_kernel_text(entry_pc, address_space)?;

        // One look at the parent: its space, and what seeds the child's bootstrap slot.
        let slot = bootstrap_slot.0;
        let (parent_space, rights) = {
            let held = parent_rec.process();
            let seed = held.caps.get(slot)?;
            match seed.kind {
                CapabilityKind::Endpoint(_) => {}
                _ => return Err(SpawnError::BootstrapNotEndpoint),
            }
            (held.life.estate.space, seed.rights)
        };
        // ADR-0082: a process is its address space. A second process in its parent's space
        // would be two tables over one memory — a thread is the parent's to start
        // (`start_thread`), and nothing else runs there.
        if address_space.is_some() && address_space == parent_space {
            return Err(SpawnError::AddressSpace(crate::mm::AddressSpaceError::InvalidHandle));
        }

        // The pid, then its record; every failure before the birth gives the pid back (`Taken`),
        // and the record waits for that pid's next spawn.
        let taken = Taken::for_child_of(parent).ok_or(SpawnError::OutOfMemory)?;
        let pid = taken.pid;
        let rec = record::claim(pid, TrapFrame::default())?;
        let mut child_caps = CapTable::new_for(pid.as_raw());
        let seed = parent_rec.caps().dup(slot, rights)?;
        child_caps.set(slot, seed)?;
        // The kernel's direct userspace child (init) gets its fixed slots — the endpoint
        // factory, the device tree, the console ring — from `init_caps` (the ABI's numbers).
        if parent == Pid::KERNEL && address_space.is_some() {
            init_caps::inject(&parent_rec.caps(), &mut child_caps);
        }

        let mut frame = TrapFrame { sepc: entry_pc.raw(), ..TrapFrame::default() };

        // A space made here (a kernel-side spawn's) with its stack's block.
        let mut made = None;
        let (child_as, stack_top) = match address_space {
            Some(handle) => {
                let sp = stack_sp.ok_or(SpawnError::InvalidStackPointer)?;
                (handle, sp)
            }
            None => {
                if stack_sp.is_some() {
                    return Err(SpawnError::InvalidStackPointer);
                }
                let handle = address_spaces.create()?;
                let (top, block) = allocate_guarded_stack(address_spaces, handle)?;
                made = Some((handle, block));
                (handle, top)
            }
        };

        // Seed minimal user frame: sp from caller, gp passed in, ra cleared so
        // accidental returns do not jump into arbitrary memory.
        frame.x[2] = stack_top.raw();
        frame.x[1] = 0;
        frame.x[3] = global_pointer;

        log_debug!(
            target: "task",
            "SPAWN-FRAME: sepc=0x{:x} sp(x2)=0x{:x} gp(x3)=0x{:x}",
            frame.sepc,
            frame.x[2],
            frame.x[3]
        );
        const SSTATUS_SPIE: usize = 1 << 5;
        const SSTATUS_SPP: usize = 1 << 8;
        const SSTATUS_SUM: usize = 1 << 18;

        // For user-mode processes (separate AS), clear SPP to run in U-mode
        // For kernel tasks (shared AS), set SPP to run in S-mode
        if address_space.is_some() {
            // Enable interrupts-on-return and permit S-mode to access user memory (SUM)
            // so that trap entry can save the frame on the user stack until sscratch swap is added.
            frame.sstatus |= SSTATUS_SPIE | SSTATUS_SUM; // U-mode task (SPP=0)
        } else {
            frame.sstatus |= SSTATUS_SPP | SSTATUS_SPIE | SSTATUS_SUM; // S-mode task
        }

        *rec.frame_mut() = frame;
        // B: inherit scheduling attributes from the parent (reset-on-exec
        // happens naturally: execd spawns fresh children).
        // A4 initial placement: deterministic round-robin across online CPUs (pre-runtime-
        // ready: the spawning hart; see `smp::assign_spawn_cpu`), inside the inherited mask (B).
        let affinity = parent_rec.affinity();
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
        rec.set_shares(parent_rec.shares());
        rec.set_trap_domain(parent_rec.trap_domain());
        if let Err(err) = address_spaces.attach(child_as, pid) {
            forget_space(address_spaces, made);
            return Err(err.into());
        }

        let mut estate =
            Estate { space: Some(child_as), bootstrap_slot: Some(slot), ..Estate::new() };
        if let Some((_, block)) = made {
            estate.image_allocs.push(block);
        }
        let newborn = Newborn { parent, parent_rec, pid, rec };
        match newborn.bear(child_caps, estate, false) {
            Ok(_) => taken.born(),
            Err(refused) => {
                let _ = address_spaces.detach(child_as, pid);
                forget_space(address_spaces, made);
                return Err(refused.into());
            }
        }
        Ok(pid)
    }

    /// A newborn thread its process refused (its leader is dying): it never ran and nobody was
    /// told its pid. Its exit is claimed like any other's and released at once.
    pub(super) fn unspawn(&mut self, parent: Pid, pid: Pid, spaces: &AddressSpaceManager) {
        let Some(claimed) = self.claim_exit(pid) else { return };
        let leader = claimed.claim.leader;
        for block in claimed.image.iter() {
            crate::mm::frame_pool::free(block);
        }
        // Its table and what it named go here, under no lock.
        drop(claimed);
        if self.publish_exit(pid, leader, alloc::vec::Vec::new(), -9, ExitReason::Killed) {
            self.release_orphan(pid, spaces);
        } else {
            let _ = self.reap_zombie(parent, pid, spaces);
        }
    }
}
