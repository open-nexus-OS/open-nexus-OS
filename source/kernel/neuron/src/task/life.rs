// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a process's lifecycle as its process lock guards it, and the order word (TASK-0330
//! P10, ADR-0082). Pure: no lock, no hart, pids as raw `u32` — every function is one hold of
//! the process lock(s) its arguments name, and answers whether it took. The gate: a process is
//! claimed for its exit once (`Live -> Exiting`); whatever is given to it is given in a hold
//! that reads `Live`; the claim takes what was given. Two processes are held in ascending pid —
//! parent before child, leader before thread, one rule: a pid is handed out after both.
//! The order word is a bit set changed by one atomic instruction each time: a kill left in it
//! is never lost and never downgraded.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `rule` below and `life_tests.rs` (host): every `test_reject_*` of the gate,
//!   and every interleaving of two and three flows (exit, foreign kill, spawn, wait and reap,
//!   freeze and thaw, gift) over these functions
//! INVARIANTS: one claim per life; no gift, no thread and no child after the claim; a zombie's
//!   exit is read once (its reap); the lists hold live pids only; an order is one AMO

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

/// An order for a task that runs on another hart, executed where it next passes the order
/// (its trap entry, its sleep, its dispatch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending {
    /// The process is being frozen: park (the trap re-executes on thaw).
    Freeze,
    /// The process is being killed: run the exit funnel.
    Kill,
}

const FREEZE: u32 = 1 << 0;
const KILL: u32 = 1 << 1;

impl Pending {
    const fn bit(self) -> u32 {
        match self {
            Self::Freeze => FREEZE,
            Self::Kill => KILL,
        }
    }

    /// The order a word's bits name: a kill dominates a freeze left beside it.
    const fn of(bits: u32) -> Option<Self> {
        if bits & KILL != 0 {
            Some(Self::Kill)
        } else if bits & FREEZE != 0 {
            Some(Self::Freeze)
        } else {
            None
        }
    }
}

/// The orders left for a task: a word any hart writes and the task's own hart takes. Every
/// change is one atomic instruction (an AMO on the target, never a load-reserved loop: a
/// neighbour that writes the line starves one for good — board, 2026-12-01), so two orders
/// written at once both arrive.
pub struct Orders(AtomicU32);

impl Orders {
    /// No order.
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Leaves `order` beside whatever is there.
    pub fn leave(&self, order: Pending) {
        self.0.fetch_or(order.bit(), Ordering::AcqRel);
    }

    /// The order left, if any — a look that takes nothing.
    pub fn peek(&self) -> Option<Pending> {
        Pending::of(self.0.load(Ordering::Acquire))
    }

    /// Takes what was left: the word is empty afterwards (the executor's question, and the
    /// exit's clearing).
    pub fn take(&self) -> Option<Pending> {
        Pending::of(self.0.swap(0, Ordering::AcqRel))
    }

    /// Withdraws a freeze that has not been executed, and only a freeze. `true`: a freeze and
    /// nothing else was left, so the task never parks for it.
    pub fn withdraw_freeze(&self) -> bool {
        self.0.fetch_and(!FREEZE, Ordering::AcqRel) == FREEZE
    }
}

/// Where a process is between its pid and its reap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State<R> {
    /// The pid is handed out, the task is being built: nobody but its spawn knows it.
    Unborn,
    /// Born: it takes gifts and orders.
    Live,
    /// Claimed by the one funnel that tears it down.
    Exiting,
    /// Torn down and off every hart; its parent's `wait` reads the exit.
    Zombie { code: i32, reason: R },
    /// Released: the record is a tombstone (pids are never reused).
    Reaped,
}

/// Why a step did not take. Nothing was changed.
#[must_use = "a refused step did not take"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The process is not `Live`: unborn, claimed or gone.
    NotLive,
    /// The child was born before.
    Born,
    /// Not the caller's child: no authority over it.
    NotYours,
    /// A thread keeps no thread list and no freeze: ask its leader.
    NotLeader,
    /// The task's funnel has not claimed it.
    NotExiting,
    /// The child has no exit to read.
    NotZombie,
    /// The task was not released: it runs, or its parent reads its exit.
    NotReleased,
    /// The two holds would nest against the pid order, or a thread's leader is not held.
    Order,
    /// A list could not grow.
    NoMemory,
}

/// What a claim takes out of a process for its funnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// Whom the exit is told to.
    pub parent: Option<u32>,
    /// `Some`: a thread of that leader's process.
    pub leader: Option<u32>,
    /// The children it leaves behind.
    pub children: Vec<u32>,
    /// A leader's threads: its funnel kills each.
    pub threads: Vec<u32>,
}

/// How an exit was published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    /// A zombie: the parent is told and reaps it.
    Zombie,
    /// A thread whose leader is gone: nobody waits for it, the publisher releases it.
    Released,
}

/// A process's lifecycle behind its process lock. `E`: what it owns besides its capability
/// table (the kernel's types; the rule only guards it), `R`: how an exit's reason is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Life<E, R> {
    state: State<R>,
    parent: Option<u32>,
    children: Vec<u32>,
    /// `None`: it is its process's leader.
    leader: Option<u32>,
    /// A leader's threads.
    threads: Vec<u32>,
    /// A leader's: its parent froze the process; a thread born meanwhile is born frozen.
    process_frozen: bool,
    /// What it owns besides its table: given into while `Live` only ([`Self::give`]), taken by
    /// the hold that claims and by the reap.
    pub estate: E,
}

impl<E, R: Copy> Life<E, R> {
    /// An unborn life.
    pub const fn new(estate: E) -> Self {
        Self {
            state: State::Unborn,
            parent: None,
            children: Vec::new(),
            leader: None,
            threads: Vec::new(),
            process_frozen: false,
            estate,
        }
    }

    pub fn state(&self) -> State<R> {
        self.state
    }

    pub fn is_live(&self) -> bool {
        matches!(self.state, State::Live)
    }

    pub fn parent(&self) -> Option<u32> {
        self.parent
    }

    /// The leader of the process it is a thread of; `None`: it is the leader.
    pub fn leader(&self) -> Option<u32> {
        self.leader
    }

    pub fn children(&self) -> &[u32] {
        &self.children
    }

    pub fn threads(&self) -> &[u32] {
        &self.threads
    }

    /// Whether its parent froze the process (a leader's answer).
    pub fn process_frozen(&self) -> bool {
        self.process_frozen
    }

    /// A zombie's exit, for the look that precedes a reap.
    pub fn exit(&self) -> Option<(i32, R)> {
        match self.state {
            State::Zombie { code, reason } => Some((code, reason)),
            _ => None,
        }
    }

    /// The bootstrap task's birth: nobody's child.
    pub fn first(&mut self) -> Result<(), Refused> {
        if !matches!(self.state, State::Unborn) {
            return Err(Refused::Born);
        }
        self.state = State::Live;
        Ok(())
    }

    /// A spawn's commit, in a hold of the parent's lock and then the child's: the parent is
    /// `Live`, the child is listed and `Live`. `thread`: the child is a thread of the parent's
    /// process — the answer names the leader it then joins ([`Self::join`]).
    pub fn birth(
        parent: &mut Self,
        parent_pid: u32,
        child: &mut Self,
        child_pid: u32,
        thread: bool,
    ) -> Result<Option<u32>, Refused> {
        if parent_pid >= child_pid {
            return Err(Refused::Order);
        }
        if !parent.is_live() {
            return Err(Refused::NotLive);
        }
        if !matches!(child.state, State::Unborn) {
            return Err(Refused::Born);
        }
        parent.children.try_reserve(1).map_err(|_| Refused::NoMemory)?;
        parent.children.push(child_pid);
        child.parent = Some(parent_pid);
        child.leader = thread.then(|| parent.leader.unwrap_or(parent_pid));
        child.state = State::Live;
        Ok(child.leader)
    }

    /// A newborn thread joins its process, in a hold of the leader's lock: the leader is `Live`
    /// and lists it. The answer is the process's freeze, which the caller applies to the
    /// newborn's thread state inside this hold (a thaw that follows finds it in the list and
    /// frozen). Refused: the process is dying — the newborn is killed through the funnel.
    pub fn join(leader: &mut Self, thread_pid: u32) -> Result<bool, Refused> {
        if leader.leader.is_some() {
            return Err(Refused::NotLeader);
        }
        if !leader.is_live() {
            return Err(Refused::NotLive);
        }
        leader.threads.try_reserve(1).map_err(|_| Refused::NoMemory)?;
        leader.threads.push(thread_pid);
        Ok(leader.process_frozen)
    }

    /// The exit's claim: `Live -> Exiting`, once. `Some`: the caller owns this life's funnel
    /// and takes, in this hold, the lists (here) and what the process was given (its table,
    /// its estate). `None`: someone else has it, or it never lived.
    pub fn claim_exit(&mut self) -> Option<Claim> {
        if !self.is_live() {
            return None;
        }
        self.state = State::Exiting;
        self.process_frozen = false;
        Some(Claim {
            parent: self.parent,
            leader: self.leader,
            children: core::mem::take(&mut self.children),
            threads: core::mem::take(&mut self.threads),
        })
    }

    /// The funnel's last step, after no hart runs on the task's space on its behalf: the exit
    /// becomes readable. A thread is published in a hold of its leader's lock and then its own
    /// (`leader`), and leaves the leader's list; with its leader gone it is released instead.
    pub fn publish(
        me: &mut Self,
        me_pid: u32,
        leader: Option<&mut Self>,
        code: i32,
        reason: R,
    ) -> Result<Published, Refused> {
        if !matches!(me.state, State::Exiting) {
            return Err(Refused::NotExiting);
        }
        if let Some(leader_pid) = me.leader {
            let leader = leader.filter(|_| leader_pid < me_pid).ok_or(Refused::Order)?;
            leader.threads.retain(|thread| *thread != me_pid);
            if !leader.is_live() {
                me.state = State::Reaped;
                return Ok(Published::Released);
            }
        }
        // Its parent's exit was claimed first ([`Self::disown`]): nobody reads this exit.
        if me.parent.is_none() {
            me.state = State::Reaped;
            return Ok(Published::Released);
        }
        me.state = State::Zombie { code, reason };
        Ok(Published::Zombie)
    }

    /// Its parent's exit was claimed (a hold of this lock alone, by the parent's funnel, for
    /// each child the claim took): nobody will read its exit. `true`: it was a zombie and is
    /// released now — the caller takes its estate in this hold. A child that still runs is
    /// released by its own publish.
    pub fn disown(&mut self, parent_pid: u32) -> bool {
        if self.parent != Some(parent_pid) {
            return false;
        }
        self.parent = None;
        let zombie = matches!(self.state, State::Zombie { .. });
        if zombie {
            self.state = State::Reaped;
        }
        zombie
    }

    /// The parent's reap, in a hold of its lock and then the child's: the zombie's exit is
    /// read once, the child leaves the parent's list. The caller takes the child's estate in
    /// this hold and frees it outside.
    pub fn reap(
        parent: &mut Self,
        parent_pid: u32,
        child: &mut Self,
        child_pid: u32,
    ) -> Result<(i32, R), Refused> {
        if parent_pid >= child_pid {
            return Err(Refused::Order);
        }
        if child.parent != Some(parent_pid) {
            return Err(Refused::NotYours);
        }
        let exit = child.exit().ok_or(Refused::NotZombie)?;
        child.state = State::Reaped;
        child.parent = None;
        parent.children.retain(|pid| *pid != child_pid);
        Ok(exit)
    }

    /// A thread published as [`Published::Released`] is nobody's child from here on (a hold of
    /// its own lock): the answer is the parent whose list then forgets it ([`Self::forget`]).
    /// The caller takes its estate in this hold.
    pub fn orphan(&mut self) -> Result<Option<u32>, Refused> {
        if !matches!(self.state, State::Reaped) {
            return Err(Refused::NotReleased);
        }
        Ok(self.parent.take())
    }

    /// A child that was released without a reap leaves the list (a hold of this lock alone: the
    /// child's own hold is over, [`Self::orphan`]).
    pub fn forget(&mut self, child_pid: u32) {
        self.children.retain(|pid| *pid != child_pid);
    }

    /// Whether something may be given to the process in this hold (a capability into its
    /// table, a start of its thread): only while it is `Live`.
    pub fn gift(&self) -> Result<(), Refused> {
        if self.is_live() {
            Ok(())
        } else {
            Err(Refused::NotLive)
        }
    }

    /// Gives into the estate if the process is `Live`.
    pub fn give<T>(&mut self, gift: impl FnOnce(&mut E) -> T) -> Result<T, Refused> {
        self.gift()?;
        Ok(gift(&mut self.estate))
    }

    /// The authority of every process order (kill, freeze, resume, a capability handed down):
    /// `me` is this process's parent and the process is `Live`, read in the hold that acts.
    pub fn authority(&self, me: u32) -> Result<(), Refused> {
        if self.parent != Some(me) {
            return Err(Refused::NotYours);
        }
        self.gift()
    }

    /// Freezes or thaws the process (its leader's lock): the hold that sets it reads the
    /// thread list, and a thread that joins afterwards reads it ([`Self::join`]).
    pub fn set_frozen(&mut self, frozen: bool) -> Result<(), Refused> {
        if self.leader.is_some() {
            return Err(Refused::NotLeader);
        }
        self.gift()?;
        self.process_frozen = frozen;
        Ok(())
    }
}

#[cfg(test)]
mod rule {
    use super::*;

    type Proc = Life<Vec<u32>, u8>;

    /// Pid 1 (first), its child 2, and 3 unborn.
    fn family() -> (Proc, Proc, Proc) {
        let (mut parent, mut child) = (Proc::new(Vec::new()), Proc::new(Vec::new()));
        assert_eq!(parent.first(), Ok(()));
        assert_eq!(Life::birth(&mut parent, 1, &mut child, 2, false), Ok(None));
        (parent, child, Proc::new(Vec::new()))
    }

    #[test]
    fn a_life_runs_from_its_birth_to_its_reap() {
        let (mut parent, mut child, _) = family();
        assert_eq!(
            (child.state(), child.parent(), parent.children()),
            (State::Live, Some(1), &[2][..])
        );
        let claim = child.claim_exit().expect("the first claim");
        assert_eq!((claim.parent, claim.leader), (Some(1), None));
        assert_eq!(child.state(), State::Exiting);
        assert_eq!(Life::reap(&mut parent, 1, &mut child, 2), Err(Refused::NotZombie));
        assert_eq!(Life::publish(&mut child, 2, None, 7, 3), Ok(Published::Zombie));
        assert_eq!(child.exit(), Some((7, 3)));
        assert_eq!(Life::reap(&mut parent, 1, &mut child, 2), Ok((7, 3)));
        assert_eq!((child.state(), parent.children().len()), (State::Reaped, 0));
        assert_eq!(Life::reap(&mut parent, 1, &mut child, 2), Err(Refused::NotYours));
    }

    #[test]
    fn a_thread_joins_its_leader_and_leaves_its_list() {
        let (_, mut leader, mut thread) = family();
        assert_eq!(Life::birth(&mut leader, 2, &mut thread, 3, true), Ok(Some(2)));
        assert_eq!(Life::join(&mut leader, 3), Ok(false));
        assert_eq!((leader.threads(), thread.leader()), (&[3][..], Some(2)));
        // A thread of a thread joins the same leader.
        let mut second = Proc::new(Vec::new());
        assert_eq!(Life::birth(&mut thread, 3, &mut second, 4, true), Ok(Some(2)));
        assert_eq!(Life::join(&mut thread, 4), Err(Refused::NotLeader));
        // Born into a frozen process: born frozen.
        assert_eq!(leader.set_frozen(true), Ok(()));
        assert_eq!(Life::join(&mut leader, 4), Ok(true));
        assert_eq!(thread.set_frozen(true), Err(Refused::NotLeader));
        // Its exit beside a live leader is a zombie, and the list forgets it.
        assert!(thread.claim_exit().is_some());
        assert_eq!(Life::publish(&mut thread, 3, None, 0, 0), Err(Refused::Order));
        assert_eq!(Life::publish(&mut thread, 3, Some(&mut leader), 0, 0), Ok(Published::Zombie));
        assert_eq!(leader.threads(), &[4]);
        // The leader's claim takes the list; a thread that exits after it is released.
        assert_eq!(leader.claim_exit().map(|claim| claim.threads), Some(alloc::vec![4]));
        assert!(!leader.process_frozen());
        assert!(second.claim_exit().is_some());
        assert_eq!(Life::publish(&mut second, 4, Some(&mut leader), 0, 0), Ok(Published::Released));
        assert_eq!(second.state(), State::Reaped);
    }

    #[test]
    fn a_released_thread_leaves_its_parents_list() {
        let (_, mut leader, mut thread) = family();
        assert_eq!(Life::birth(&mut leader, 2, &mut thread, 3, true), Ok(Some(2)));
        assert_eq!(Life::join(&mut leader, 3), Ok(false));
        let mut second = Proc::new(Vec::new());
        assert_eq!(Life::birth(&mut thread, 3, &mut second, 4, true), Ok(Some(2)));
        assert_eq!(second.orphan(), Err(Refused::NotReleased), "it lives");
        assert!(leader.claim_exit().is_some() && second.claim_exit().is_some());
        assert_eq!(Life::publish(&mut second, 4, Some(&mut leader), 0, 0), Ok(Published::Released));
        // Nobody reads its exit, so its parent — here a sibling — does not keep it.
        assert_eq!(Life::reap(&mut thread, 3, &mut second, 4), Err(Refused::NotZombie));
        assert_eq!(second.orphan(), Ok(Some(3)));
        thread.forget(4);
        assert!(thread.children().is_empty());
        assert_eq!(second.orphan(), Ok(None), "once");
        // A zombie waits for its parent: it is not released.
        assert!(thread.claim_exit().is_some());
        let mut alive = Proc::new(Vec::new());
        assert_eq!(alive.first(), Ok(()));
        assert_eq!(Life::publish(&mut thread, 3, Some(&mut alive), 0, 0), Ok(Published::Zombie));
        assert_eq!(thread.orphan(), Err(Refused::NotReleased));
    }

    #[test]
    fn test_reject_second_claim_of_one_exit() {
        let (_, mut child, mut unborn) = family();
        assert!(child.claim_exit().is_some());
        assert_eq!(child.claim_exit(), None);
        assert_eq!(Life::publish(&mut child, 2, None, 0, 0), Ok(Published::Zombie));
        assert_eq!(child.claim_exit(), None, "a zombie is not claimed again");
        assert_eq!(Life::publish(&mut child, 2, None, 1, 1), Err(Refused::NotExiting));
        assert_eq!(unborn.claim_exit(), None, "an unborn life has no exit");
    }

    #[test]
    fn test_reject_gift_to_an_exiting_process() {
        let (_, mut child, mut unborn) = family();
        assert_eq!(child.give(|estate| estate.push(9)), Ok(()));
        assert!(child.claim_exit().is_some());
        assert_eq!(child.gift(), Err(Refused::NotLive));
        assert_eq!(child.give(|estate| estate.push(9)), Err(Refused::NotLive));
        assert_eq!(child.estate, [9], "a refused gift left nothing");
        assert_eq!(unborn.gift(), Err(Refused::NotLive));
        // A child is a gift too: an exiting parent gets none.
        assert_eq!(Life::birth(&mut child, 2, &mut unborn, 3, false), Err(Refused::NotLive));
        assert_eq!(unborn.state(), State::Unborn);
    }

    #[test]
    fn test_reject_order_from_a_non_parent() {
        let (parent, mut child, _) = family();
        assert_eq!(child.authority(1), Ok(()));
        assert_eq!(child.authority(2), Err(Refused::NotYours), "not over itself");
        assert_eq!(child.authority(5), Err(Refused::NotYours));
        assert_eq!(parent.authority(0), Err(Refused::NotYours), "the first task has no parent");
        assert!(child.claim_exit().is_some());
        assert_eq!(child.authority(1), Err(Refused::NotLive), "nor over the dying");
        assert_eq!(child.set_frozen(true), Err(Refused::NotLive));
    }

    #[test]
    fn test_reject_thread_joining_a_dying_process() {
        let (_, mut leader, mut thread) = family();
        assert_eq!(Life::birth(&mut leader, 2, &mut thread, 3, true), Ok(Some(2)));
        assert!(leader.claim_exit().is_some());
        assert_eq!(Life::join(&mut leader, 3), Err(Refused::NotLive));
        assert!(leader.threads().is_empty());
    }

    #[test]
    fn test_reject_join_a_thread_of_another_process() {
        // ADR-0105: a thread is its own process's to join — not even its process's parent's.
        let (mut other, mut leader, mut thread) = family();
        assert_eq!(Life::birth(&mut leader, 2, &mut thread, 3, true), Ok(Some(2)));
        assert!(thread.claim_exit().is_some());
        assert_eq!(Life::publish(&mut thread, 3, Some(&mut leader), 0, 0), Ok(Published::Zombie));
        assert_eq!(Life::reap(&mut other, 1, &mut thread, 3), Err(Refused::NotYours));
        assert_eq!(Life::reap(&mut leader, 2, &mut thread, 3), Ok((0, 0)));
    }

    #[test]
    fn test_reject_a_hold_against_the_pid_order_and_a_second_birth() {
        let (mut parent, mut child, mut unborn) = family();
        assert_eq!(Life::birth(&mut child, 3, &mut unborn, 3, false), Err(Refused::Order));
        assert_eq!(Life::birth(&mut child, 4, &mut unborn, 3, false), Err(Refused::Order));
        assert_eq!(Life::birth(&mut parent, 1, &mut child, 2, false), Err(Refused::Born));
        assert_eq!(child.first(), Err(Refused::Born));
        assert_eq!(parent.children(), &[2], "a refused birth lists nothing");
        assert_eq!(Life::reap(&mut child, 2, &mut parent, 1), Err(Refused::Order));
    }

    #[test]
    fn test_reject_a_freeze_that_downgrades_a_kill() {
        for first in [Pending::Kill, Pending::Freeze] {
            let orders = Orders::new();
            let second = if first == Pending::Kill { Pending::Freeze } else { Pending::Kill };
            orders.leave(first);
            orders.leave(second);
            assert_eq!(orders.peek(), Some(Pending::Kill));
            // A resume withdraws the freeze beside it, never the kill.
            assert!(!orders.withdraw_freeze());
            assert_eq!(orders.take(), Some(Pending::Kill));
            assert_eq!(orders.take(), None, "taken once");
        }
        let orders = Orders::new();
        assert!(!orders.withdraw_freeze(), "nothing to withdraw");
        orders.leave(Pending::Freeze);
        assert_eq!(orders.peek(), Some(Pending::Freeze));
        assert!(orders.withdraw_freeze());
        assert_eq!(orders.take(), None, "a withdrawn freeze is not executed");
        orders.leave(Pending::Kill);
        assert!(!orders.withdraw_freeze());
        assert_eq!(orders.peek(), Some(Pending::Kill));
    }
}

/// How pids are handed out: the order the birth's two holds rely on (pure, host-tested here).
#[path = "pids.rs"]
pub mod pids;

#[cfg(test)]
#[path = "life_model.rs"]
mod model;
#[cfg(test)]
#[path = "life_tests.rs"]
mod tests;
