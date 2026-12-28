// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! RFC-0062: Kernel timer capability — per-hart timer table and deadline queue.
//!
//! CONTEXT: Manages timer objects created via `timer_create`. Each timer is bound
//! to a notification endpoint and delivers `OP_TIMER_FIRED` events on expiry.
//!
//! OWNERS: @kernel
//! STATUS: Draft (RFC-0062 Phase D.2)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU selftests + boot markers
//!
//! INVARIANTS:
//! - Drift-free periodic rearm: `next_deadline += interval_ns * (1 + missed)`, never
//!   `now + interval` — a timer delivered late skips to its next slot ahead of `now`
//! - Coalescing: at most one pending event per timer; `missed` counter for skipped ticks
//! - The table grows with its timers (ADR-0093): the kernel heap bounds it, and one process has
//!   at most `MAX_TIMERS_PER_OWNER`; past either → `ResourceExhausted`. O(log n) queue
//!   operations; an expiry sets the gates exact with one walk of the table
//! - Cap lifecycle: closing a timer cap removes it from all queues
//! - The table is behind its own lock (class `ipc`, RFC-0102; TASK-0330 P4): a hart delivers
//!   what fired under no kernel lock. The gates (`NEXT_CAP_NS`, each hart's floor) are lowered
//!   and set exact inside that lock — which makes the cap walks serial (`own_deadlines::
//!   try_begin` always begins in it).
//! - A delivery is one hold of that lock, from the pop to the last event sent
//!   ([`HartTimers::deliver`]): one timer's events reach its endpoint in the order they fired,
//!   whichever harts deliver, and an endpoint's death ([`HartTimers::forget_endpoint`]) comes
//!   after every fire popped for it — its id is given out again. So the table is the first of
//!   the IPC objects in their order (key 0; an endpoint is keyed by its address): a path that
//!   holds an endpoint, a waitset or a fence takes no timer.

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::fmt;

use crate::sync::lock_rank::Class;
use crate::sync::ranked::RankedLock;

/// The timers one process may have at once: a valve against a runaway process, not the table's
/// size. It was the whole system's bound until 2026-12-28 (board: with 25 timers of the system's
/// own, the desktop's 40th app got none and its clock stood).
pub(crate) const MAX_TIMERS_PER_OWNER: usize = 64;

/// Timers one delivery pass fires at most, so an interrupt's work has an end however many are
/// due; the hart's timer is armed for the earliest of the rest.
const DELIVER_A_PASS: usize = 64;

/// What one timer more may cost the heap: a node of the table's map, one of the queue's, and the
/// list of a deadline.
const HEAP_BYTES: usize = 32 * core::mem::size_of::<TimerState>();

/// The earliest armed timer-cap deadline (ns; `u64::MAX`: none) — a lower bound read without
/// a lock by the idle hart deciding whether its delivery is due (TASK-0363 P6/P4).
/// Lowered by every arm, set exactly by every expiry pass; a bound too low costs one locked
/// look, a bound too high would lose an expiry, which these two rules prevent.
static NEXT_CAP_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);

/// The earliest armed timer-cap deadline, or `u64::MAX` (see [`NEXT_CAP_NS`]).
pub(crate) fn next_cap_ns() -> u64 {
    NEXT_CAP_NS.load(core::sync::atomic::Ordering::Acquire)
}

/// Unique timer identifier within a hart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TimerId(pub(crate) u32);

/// Timer operation error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerError {
    /// The heap has no room for a timer, or the owner has its share.
    ResourceExhausted,
    /// Timer ID not found in table.
    InvalidHandle,
    /// Timer is already armed — must cancel before re-arming.
    AlreadyArmed,
}

/// Timer state — stored in the per-hart timer table.
#[derive(Debug, Clone)]
pub struct TimerState {
    /// Task that owns this timer (for lifecycle management).
    pub owner_pid: u32,
    /// Endpoint that receives `OP_TIMER_FIRED` events.
    pub notify_ep: u32,
    /// Absolute monotonic deadline (nanoseconds).
    pub deadline_ns: u64,
    /// Periodic interval (0 = one-shot).
    pub interval_ns: u64,
    /// Monotonic fire count.
    pub seq: u32,
    /// Coalesced ticks since last delivery.
    pub missed: u32,
    /// Whether the timer is currently armed.
    pub armed: bool,
    /// The CPU it was armed on — whose timer wakes for it (TASK-0363 P8).
    pub arm_cpu: u32,
}

/// The timers, behind their lock: every operation is one hold of it.
pub struct HartTimers {
    inner: RankedLock<Timers>,
}

/// What a hold of the table does: the detail of this hart's activity tag while it holds it
/// (`smp::tlb::ACT_TIMERS`). A stall line then names the holder and its operation by itself —
/// board cycle 5's hang (2026-11-27) was a hold of this table nobody could name.
#[derive(Clone, Copy)]
enum Op {
    Alloc = 1,
    Arm = 2,
    Disarm = 3,
    Free = 4,
    Deliver = 5,
    OwnedBy = 6,
    FreeOwned = 7,
    ForgetEndpoint = 8,
    Len = 9,
}

impl Op {
    /// Names the hold that follows. Taken before the lock: a wait for it shows as a spin on the
    /// table's address, and the spin restores this tag once the table is held.
    fn tag(self) -> Tag {
        Tag(crate::smp::tlb::swap_activity(crate::smp::tlb::ACT_TIMERS, self as usize))
    }
}

/// The tag this hart had before a hold of the table, restored when the hold is over.
struct Tag(usize);

impl Drop for Tag {
    fn drop(&mut self) {
        crate::smp::tlb::restore_activity(self.0);
    }
}

impl HartTimers {
    pub fn new() -> Self {
        let inner = RankedLock::new(Class::Ipc, Timers::new());
        // The first of the IPC objects: a delivery sends while it holds the table.
        inner.set_key(0);
        Self { inner }
    }

    /// The table lock's address — what a spin tag (`ACT_SPIN_WAIT`) names while a hart waits
    /// for it (`KINIT: timer table at 0x…`).
    pub fn lock_at(&self) -> usize {
        &self.inner as *const RankedLock<Timers> as usize
    }

    /// Allocate a new timer slot. Returns the timer ID.
    pub fn alloc(
        &self,
        owner_pid: u32,
        notify_ep: u32,
        interval_ns: u64,
    ) -> Result<TimerId, TimerError> {
        // Asked before the table is held: the heap may grow for it.
        if !crate::kheap::admits(HEAP_BYTES) {
            return Err(TimerError::ResourceExhausted);
        }
        let _op = Op::Alloc.tag();
        self.inner.lock().alloc(owner_pid, notify_ep, interval_ns)
    }

    /// Arm a timer with an absolute deadline, on CPU `cpu` (whose timer wakes for it).
    pub fn arm(&self, timer_id: TimerId, deadline_ns: u64, cpu: u32) -> Result<(), TimerError> {
        let _op = Op::Arm.tag();
        self.inner.lock().arm(timer_id, deadline_ns, cpu)
    }

    /// Disarm a timer. An event already sent stays queued on its endpoint.
    pub fn disarm(&self, timer_id: TimerId) -> Result<(), TimerError> {
        let _op = Op::Disarm.tag();
        self.inner.lock().disarm(timer_id)
    }

    /// Remove a timer entirely (called on cap close).
    pub fn free(&self, timer_id: TimerId) -> Result<(), TimerError> {
        let _op = Op::Free.tag();
        self.inner.lock().free(timer_id)
    }

    /// Pops the timers whose deadline <= now, earliest first, and hands each to `send` in the
    /// hold of the table that popped it — one timer a hold, so the table is held for one send
    /// and one wake however many fire together (the board: 290 us for a tick's timers in one
    /// hold). `send` takes the timer's endpoint and what a wake takes (a thread, a run
    /// queue), never a waitset, a fence or a timer. Returns how many fired: at most
    /// [`DELIVER_A_PASS`], the rest at the hart's next pass (it re-arms for the earliest).
    pub fn deliver(&self, now: u64, mut send: impl FnMut(TimerId, &TimerState)) -> usize {
        let mut fired = 0;
        while fired < DELIVER_A_PASS {
            let _op = Op::Deliver.tag();
            let mut timers = self.inner.lock();
            let Some((id, state)) = timers.pop_expired(now) else { break };
            send(id, &state);
            fired += 1;
        }
        fired
    }

    #[cfg(test)]
    /// The timers [`Self::deliver`] would hand out at `now` (test-only helper).
    pub fn pop_expired(&self, now: u64) -> Vec<(TimerId, TimerState)> {
        let mut fired = Vec::new();
        self.deliver(now, |id, state| fired.push((id, state.clone())));
        fired
    }

    /// Check whether a timer exists and is owned by the given PID.
    pub fn owned_by(&self, timer_id: TimerId, pid: u32) -> bool {
        let _op = Op::OwnedBy.tag();
        self.inner.lock().owned_by(timer_id, pid)
    }

    /// Frees every timer `pid` owns — its exit (TASK-0333 6a: a task's objects die with it,
    /// as a `cap_close` of each would free them). Returns how many.
    pub fn free_owned_by(&self, pid: u32) -> usize {
        let _op = Op::FreeOwned.tag();
        self.inner.lock().free_owned_by(pid)
    }

    /// Frees every timer that notifies `endpoint` — the endpoint died, so a fire would write
    /// into whatever its slot holds next. A delivery is one hold of the table, so every fire
    /// popped for the endpoint was sent before this returns. Returns how many timers.
    pub fn forget_endpoint(&self, endpoint: u32) -> usize {
        let _op = Op::ForgetEndpoint.tag();
        self.inner.lock().forget_endpoint(endpoint)
    }

    /// Live timers (the record).
    pub fn len(&self) -> usize {
        let _op = Op::Len.tag();
        self.inner.lock().len()
    }

    #[cfg(test)]
    /// Get the timer state (test-only helper).
    pub fn get(&self, timer_id: TimerId) -> Option<TimerState> {
        self.inner.lock().get(timer_id).cloned()
    }

    #[cfg(test)]
    pub fn earliest_deadline(&self) -> Option<u64> {
        self.inner.lock().earliest_deadline()
    }
}

/// The timer table and its deadline queue.
struct Timers {
    /// Timer table: timer_id -> TimerState.
    table: BTreeMap<u32, TimerState>,
    /// Deadline queue: deadline_ns -> Vec<TimerId>.
    /// Sorted ascending by deadline_ns. Multiple timers may share the same deadline.
    queue: BTreeMap<u64, Vec<TimerId>>,
    /// Next available timer ID.
    next_id: u32,
}

impl Timers {
    const fn new() -> Self {
        Self { table: BTreeMap::new(), queue: BTreeMap::new(), next_id: 1 }
    }

    /// Allocate a new timer slot. Returns the timer ID.
    pub fn alloc(
        &mut self,
        owner_pid: u32,
        notify_ep: u32,
        interval_ns: u64,
    ) -> Result<TimerId, TimerError> {
        let owned = self.table.values().filter(|t| t.owner_pid == owner_pid).count();
        if owned >= MAX_TIMERS_PER_OWNER {
            return Err(TimerError::ResourceExhausted);
        }
        // Wrap-around collision handling: probe until we find a free ID.
        let mut id = self.next_id;
        loop {
            self.next_id = self.next_id.wrapping_add(1);
            if !self.table.contains_key(&id) {
                break;
            }
            id = self.next_id;
        }
        self.table.insert(
            id,
            TimerState {
                owner_pid,
                notify_ep,
                deadline_ns: 0,
                interval_ns,
                seq: 0,
                missed: 0,
                armed: false,
                arm_cpu: 0,
            },
        );
        Ok(TimerId(id))
    }

    /// Arm a timer with an absolute deadline, on CPU `cpu` (whose timer wakes for it).
    pub fn arm(&mut self, timer_id: TimerId, deadline_ns: u64, cpu: u32) -> Result<(), TimerError> {
        let t = self.table.get_mut(&timer_id.0).ok_or(TimerError::InvalidHandle)?;
        if t.armed {
            return Err(TimerError::AlreadyArmed);
        }
        t.deadline_ns = deadline_ns;
        t.armed = true;
        t.arm_cpu = cpu;
        self.queue.entry(deadline_ns).or_default().push(timer_id);
        NEXT_CAP_NS.fetch_min(deadline_ns, core::sync::atomic::Ordering::AcqRel);
        use crate::trap::own_deadlines as own;
        own::lower(own::Kind::Cap, cpu as usize, deadline_ns);
        Ok(())
    }

    /// The gates are exact again: the earliest armed deadline, and each hart's own (TASK-0363
    /// P8) — set together, so a hart's own floor is never below the global one for long.
    fn publish_gates(&self) {
        NEXT_CAP_NS.store(
            self.earliest_deadline().unwrap_or(u64::MAX),
            core::sync::atomic::Ordering::Release,
        );
        use crate::trap::own_deadlines as own;
        // The table's hold makes the cap walks serial, so this one begins. A skip would still
        // keep the floors lower bounds (what was armed since the last walk stays noted).
        let walk = own::try_begin(own::Kind::Cap);
        debug_assert!(walk.is_some(), "cap walk outside the timer table's hold");
        let Some(walk) = walk else { return };
        for (cpu, deadline) in self.armed() {
            walk.note(cpu as usize, deadline);
        }
        walk.publish();
    }

    /// Disarm a timer. No event is delivered for a disarmed timer.
    pub fn disarm(&mut self, timer_id: TimerId) -> Result<(), TimerError> {
        let t = self.table.get_mut(&timer_id.0).ok_or(TimerError::InvalidHandle)?;
        if !t.armed {
            return Ok(());
        }
        let deadline = t.deadline_ns;
        t.armed = false;
        // Remove from queue
        if let Some(entries) = self.queue.get_mut(&deadline) {
            entries.retain(|id| *id != timer_id);
            if entries.is_empty() {
                self.queue.remove(&deadline);
            }
        }
        // Exact again: a cancelled pacer timer does not leave a gate that wakes a locked look.
        self.publish_gates();
        Ok(())
    }

    /// Remove a timer entirely (called on cap close).
    pub fn free(&mut self, timer_id: TimerId) -> Result<(), TimerError> {
        // Disarm first to clean up queue entry
        let _ = self.disarm(timer_id);
        self.table.remove(&timer_id.0).ok_or(TimerError::InvalidHandle)?;
        Ok(())
    }

    #[cfg(test)]
    /// Get the timer state (test-only helper).
    pub fn get(&self, timer_id: TimerId) -> Option<&TimerState> {
        self.table.get(&timer_id.0)
    }

    /// Pop all timers whose deadline <= now. Returns (timer_id, TimerState clone) pairs.
    /// Pops one timer whose deadline <= now — the earliest, timers of one deadline in the
    /// order they were armed — and re-arms it if it is periodic. `None`: nothing is due.
    pub fn pop_expired(&mut self, now: u64) -> Option<(TimerId, TimerState)> {
        let mut dropped = false;
        let fired = loop {
            let Some(timer_id) = crate::deadline_rule::pop_due(&mut self.queue, now) else {
                break None;
            };
            dropped = true;
            let Some(t) = self.table.get_mut(&timer_id.0) else { continue };
            if !t.armed || t.deadline_ns > now {
                continue;
            }
            // The frame says how many periods it stands for (`missed`): a periodic timer
            // delivered late skips them, ahead of `now` on its own phase
            // (`deadline_rule::periodic_rearm`, host-tested).
            let (next, behind) =
                crate::deadline_rule::periodic_rearm(t.deadline_ns, t.interval_ns, now);
            t.missed = u32::try_from(behind).unwrap_or(u32::MAX);
            let state = t.clone();
            if t.interval_ns > 0 {
                // Periodic: drift-free rearm, back into the queue.
                t.deadline_ns = next;
                t.seq = t.seq.wrapping_add(1).wrapping_add(t.missed);
                self.queue.entry(next).or_default().push(timer_id);
            } else {
                // One-shot: disarm
                t.armed = false;
                t.seq = t.seq.wrapping_add(1);
            }
            break Some((timer_id, state));
        };
        if dropped {
            self.publish_gates();
        }
        fired
    }

    /// Get the earliest deadline in the queue.
    pub fn earliest_deadline(&self) -> Option<u64> {
        self.queue.keys().next().copied()
    }

    /// Every armed timer as `(cpu it was armed on, deadline)` — each hart's own floor
    /// (TASK-0363 P8).
    pub fn armed(&self) -> impl Iterator<Item = (u32, u64)> + '_ {
        self.table.values().filter(|t| t.armed).map(|t| (t.arm_cpu, t.deadline_ns))
    }

    /// Check whether a timer exists and is owned by the given PID.
    pub fn owned_by(&self, timer_id: TimerId, pid: u32) -> bool {
        self.table.get(&timer_id.0).is_some_and(|t| t.owner_pid == pid)
    }

    /// Frees every timer `pid` owns — its exit (TASK-0333 6a: a task's objects die with it,
    /// as a `cap_close` of each would free them). Returns how many.
    pub fn free_owned_by(&mut self, pid: u32) -> usize {
        let ids: Vec<u32> =
            self.table.iter().filter(|(_, t)| t.owner_pid == pid).map(|(id, _)| *id).collect();
        for id in &ids {
            let _ = self.free(TimerId(*id));
        }
        ids.len()
    }

    /// Frees every timer that notifies `endpoint` — the endpoint died, so a fire would write
    /// into whatever its slot holds next. Returns how many.
    pub fn forget_endpoint(&mut self, endpoint: u32) -> usize {
        let ids: Vec<u32> =
            self.table.iter().filter(|(_, t)| t.notify_ep == endpoint).map(|(id, _)| *id).collect();
        for id in &ids {
            let _ = self.free(TimerId(*id));
        }
        ids.len()
    }

    /// Live timers (the record).
    pub fn len(&self) -> usize {
        self.table.len()
    }
}

impl fmt::Debug for HartTimers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let timers = self.inner.lock();
        f.debug_struct("HartTimers")
            .field("table_len", &timers.table.len())
            .field("queue_len", &timers.queue.len())
            .field("next_id", &timers.next_id)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_timers() -> HartTimers {
        HartTimers::new()
    }

    #[test]
    fn alloc_increments_id() {
        let ht = new_timers();
        let id1 = ht.alloc(1, 10, 0).unwrap();
        let id2 = ht.alloc(1, 10, 0).unwrap();
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_reject_a_timer_past_its_owners_share() {
        let ht = new_timers();
        let first = ht.alloc(1, 10, 0).unwrap();
        for _ in 1..MAX_TIMERS_PER_OWNER {
            ht.alloc(1, 10, 0).unwrap();
        }
        assert_eq!(ht.alloc(1, 10, 0), Err(TimerError::ResourceExhausted));
        // The next process is not refused for it, and a freed one is given again.
        assert!(ht.alloc(2, 10, 0).is_ok());
        ht.free(first).unwrap();
        assert!(ht.alloc(1, 10, 0).is_ok());
        assert_eq!(ht.len(), MAX_TIMERS_PER_OWNER + 1);
    }

    #[test]
    fn test_reject_a_timer_the_heap_has_no_room_for() {
        let ht = new_timers();
        let _pool = crate::kheap::refusal::PoolRefuses::new();
        assert_eq!(ht.alloc(1, 10, 0), Err(TimerError::ResourceExhausted));
        assert_eq!(ht.len(), 0);
    }

    /// A timer for each of 300 processes, all due at once: a pass ends after its share and says
    /// so by what it leaves due, the next ones deliver the rest, each timer once.
    #[test]
    fn many_due_timers_are_delivered_in_passes() {
        let ht = new_timers();
        for pid in 0..300 {
            let id = ht.alloc(pid, 10, 0).unwrap();
            ht.arm(id, 100 + u64::from(pid), 0).unwrap();
        }
        let mut owners = Vec::new();
        let mut passes = Vec::new();
        while ht.earliest_deadline().is_some() {
            passes.push(ht.deliver(1_000, |_, state| owners.push(state.owner_pid)));
        }
        assert_eq!(passes, [64, 64, 64, 64, 44]);
        assert_eq!(owners, (0..300).collect::<Vec<u32>>(), "the earliest first");
    }

    #[test]
    fn arm_and_pop_expired() {
        let ht = new_timers();
        let id = ht.alloc(1, 10, 0).unwrap();
        ht.arm(id, 100, 0).unwrap();
        // Not yet expired
        assert!(ht.pop_expired(50).is_empty());
        // Expired
        let expired = ht.pop_expired(100);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].0, id);
        // One-shot is now disarmed
        assert!(!ht.get(id).unwrap().armed);
    }

    #[test]
    fn periodic_rearm_is_drift_free() {
        let ht = new_timers();
        let interval = 1_000_000;
        let id = ht.alloc(1, 10, interval).unwrap();
        ht.arm(id, 100_000, 0).unwrap();

        // First fire at 100_000
        let expired = ht.pop_expired(100_000);
        assert_eq!(expired.len(), 1);

        // After rearm, deadline should be 100_000 + interval = 1_100_000
        let t = ht.get(id).unwrap();
        assert_eq!(t.deadline_ns, 100_000 + interval);
        assert!(t.armed);

        // Second fire at 1_100_000
        let expired2 = ht.pop_expired(1_100_000);
        assert_eq!(expired2.len(), 1);
        assert_eq!(ht.get(id).unwrap().deadline_ns, 100_000 + 2 * interval);
    }

    #[test]
    fn disarm_removes_from_queue() {
        let ht = new_timers();
        let id = ht.alloc(1, 10, 0).unwrap();
        ht.arm(id, 100, 0).unwrap();
        ht.disarm(id).unwrap();
        assert!(!ht.get(id).unwrap().armed);
        assert!(ht.pop_expired(200).is_empty());
    }

    #[test]
    fn free_removes_timer() {
        let ht = new_timers();
        let id = ht.alloc(1, 10, 0).unwrap();
        ht.free(id).unwrap();
        assert!(ht.get(id).is_none());
    }

    #[test]
    fn already_armed_rejected() {
        let ht = new_timers();
        let id = ht.alloc(1, 10, 0).unwrap();
        ht.arm(id, 100, 0).unwrap();
        assert_eq!(ht.arm(id, 200, 0), Err(TimerError::AlreadyArmed));
    }

    #[test]
    fn earliest_deadline_returns_min() {
        let ht = new_timers();
        let a = ht.alloc(1, 10, 0).unwrap();
        let b = ht.alloc(1, 10, 0).unwrap();
        ht.arm(a, 500, 0).unwrap();
        ht.arm(b, 100, 0).unwrap();
        assert_eq!(ht.earliest_deadline(), Some(100));
    }
}
