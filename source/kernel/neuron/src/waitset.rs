// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! RFC-0033: Waitset kernel object — wait on multiple endpoints, wake on first ready.
//!
//! CONTEXT: A waitset is a bounded set of endpoint members. A task blocks on the
//! whole set via `waitset_wait`; it wakes as soon as *any* member has a pending
//! message (or the deadline elapses). Because kernel timers "fire" by sending to a
//! notify endpoint (see `timer.rs` + `process_expired_timers`), a timer-notify
//! endpoint can be a waitset member — so one waitset unifies command, completion,
//! and *deterministic pacing* waits without a recv-timeout-as-clock hack.
//!
//! OWNERS: @kernel
//! STATUS: Draft (RFC-0033 Phase 1)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: host unit tests (this file) + QEMU selftest marker `SELFTEST: waitset wake ok`
//!
//! DESIGN: This module holds only the *pure table logic* (membership + bookkeeping)
//! and a pure readiness-aggregation helper [`first_ready`]. It is deliberately free
//! of any riscv/MMIO/router coupling (endpoints and owners are raw `u32` ids, exactly
//! as `CapabilityKind::Timer` stores a raw `u32`), so it compiles and is unit-tested
//! on the host. The syscall layer (`syscall/api.rs`, riscv-only) maps `EndpointId`/`Pid`
//! to these ids and drives the block/wake machinery; that integration is proven at
//! boot by the QEMU selftest. Keeping the data structure host-testable makes the host
//! the deterministic oracle (RFC-0033 §Proof) — QEMU timing never decides correctness.
//!
//! WRITABLE MEMBERS (TASK-0339, RFC-0033 amendment): a member is a word — the endpoint id and,
//! above it, its interest. A receiver's member is ready when a message is pending; a SENDER's
//! member (added through a SEND-only capability) is ready when the queue has room, and only
//! while ARMED: the sender found the queue full, armed the member, and is told once — the wait
//! that reports it disarms it, the next add re-arms it. So a server never parks on a slow
//! client and never spins on a client with room it has nothing to send to.
//!
//! LOCKING (TASK-0330 P2, ADR-0102): each waitset sits behind its own lock (`sync::slot_table`,
//! class `ipc`); the table's methods take `&self`. A wait copies the member words out and
//! visits the endpoints without the waitset's lock — a member added meanwhile is seen by the
//! next wait.
//!
//! INVARIANTS:
//! - The table grows with its waitsets (ADR-0093): the kernel heap bounds it, and one process
//!   has at most `MAX_WAITSETS_PER_OWNER`; past either → `ResourceExhausted`.
//! - An id whose waitset was freed names nothing, also once its slot holds another waitset.
//! - Bounded members: at most `MAX_WAITSET_MEMBERS` (64) per waitset; over-limit → `ResourceExhausted`.
//! - Member set is deduplicated: adding an endpoint already present is a no-op (`Ok`); arming a
//!   writable member already present re-arms it. A receiver's and a sender's member of one
//!   endpoint are two members.
//! - Ownership: a waitset records its owner pid; the syscall layer rejects cross-owner use.
//! - Cap lifecycle: closing a waitset cap frees its table entry (no dangling members).

// On the host, the only consumer of this table is the unit-test module below — the
// syscall layer that drives it is riscv-only (`cfg(target_os = "none")`). Suppress the
// resulting dead-code noise off-target; the riscv build keeps strict `deny(warnings)`
// dead-code detection because the syscall handlers there exercise every item.
#![cfg_attr(not(target_os = "none"), allow(dead_code))]

extern crate alloc;
use alloc::vec::Vec;

use crate::sync::lock_rank::Class;
use crate::sync::slot_table::SlotTable;
use core::fmt;

/// The waitsets one process may have at once: a valve against a runaway process, not the table's
/// size. It was the whole system's bound until 2026-12-28.
pub(crate) const MAX_WAITSETS_PER_OWNER: usize = 64;

/// Maximum number of endpoint members per waitset (RFC-0033 hard bound). It must cover
/// init's full control-channel set PLUS its respawn timer, so the routing responder blocks
/// reactively on all of them at once. 32 was sized for ~23 services; at 33 services the
/// timer no longer fit, the add failed silently and a crashed service was never restarted
/// (TASK-0067, measured on the smp1 lane) — 64 gives room, init now adds its timer first and
/// says so loudly when a member does not fit. The wait path snapshots members into a stack
/// buffer of this size (256 bytes).
///
/// MIRROR: `nexus_abi::WAITSET_MEMBERS_MAX`; `scripts/check-ipc-bounds.sh` fails the build if
/// the two differ.
pub(crate) const MAX_WAITSET_MEMBERS: usize = 64;

/// A member word's interest bit: the member waits for ROOM to send, not for a message.
pub(crate) const MEMBER_WRITABLE: u32 = 1 << 31;
/// A writable member's arm: its owner found the queue full and is told once when it has room.
pub(crate) const MEMBER_ARMED: u32 = 1 << 30;
const MEMBER_FLAGS: u32 = MEMBER_WRITABLE | MEMBER_ARMED;

/// The endpoint a member word names (endpoint ids stay far below the flag bits: the router's
/// quota is a few hundred).
#[inline]
pub(crate) const fn member_endpoint(member: u32) -> u32 {
    member & !MEMBER_FLAGS
}

/// Whether a member waits for room to send.
#[inline]
pub(crate) const fn member_writable(member: u32) -> bool {
    member & MEMBER_WRITABLE != 0
}

/// Whether a writable member is armed.
#[inline]
pub(crate) const fn member_armed(member: u32) -> bool {
    member & MEMBER_ARMED != 0
}

/// Opaque kernel-local waitset identifier (type-safe currency for the table API).
///
/// The capability stores the raw `u32` (mirroring `CapabilityKind::Timer(u32)`), so
/// `cap` stays independent of this module; the syscall layer wraps/unwraps the newtype.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct WaitsetId(pub u32);

/// Waitset operation error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitsetError {
    /// The heap has no slot, the owner has its share, or the member set is already full.
    ResourceExhausted,
    /// Waitset id not found in the table.
    InvalidHandle,
}

/// A single waitset: its owner and its bounded member set.
#[derive(Debug, Clone)]
pub struct WaitsetEntry {
    /// Task that owns this waitset (lifecycle + cross-owner rejection).
    pub owner_pid: u32,
    /// Endpoint ids that make up the set (deduplicated, `<= MAX_WAITSET_MEMBERS`).
    pub members: Vec<u32>,
}

/// The waitsets: each behind its own lock (class `ipc`), found by its id without a table lock
/// (TASK-0330 P2, ADR-0102). An id whose waitset was freed names nothing.
pub struct WaitsetTable {
    slots: SlotTable<WaitsetEntry>,
}

impl WaitsetTable {
    pub fn new() -> Self {
        Self { slots: SlotTable::new(Class::Ipc) }
    }

    /// Allocate a new, empty waitset owned by `owner_pid`. Returns its id.
    pub fn alloc(&self, owner_pid: u32) -> Result<WaitsetId, WaitsetError> {
        let mut owned = 0;
        self.slots.each(|entry| owned += usize::from(entry.owner_pid == owner_pid));
        if owned >= MAX_WAITSETS_PER_OWNER {
            return Err(WaitsetError::ResourceExhausted);
        }
        self.slots
            .insert(WaitsetEntry { owner_pid, members: Vec::new() })
            .map(WaitsetId)
            .ok_or(WaitsetError::ResourceExhausted)
    }

    /// Add `endpoint` as a member. Bounded + deduplicated.
    ///
    /// Returns `Ok` if the endpoint is now a member (including the already-present case);
    /// `ResourceExhausted` if the set is full; `InvalidHandle` if the waitset is unknown.
    pub fn add_member(&self, id: WaitsetId, endpoint: u32) -> Result<(), WaitsetError> {
        let add = |entry: &mut WaitsetEntry| {
            if endpoint & MEMBER_FLAGS != 0 {
                return Err(WaitsetError::InvalidHandle);
            }
            if entry.members.contains(&endpoint) {
                return Ok(());
            }
            if entry.members.len() >= MAX_WAITSET_MEMBERS {
                return Err(WaitsetError::ResourceExhausted);
            }
            entry.members.push(endpoint);
            Ok(())
        };
        self.slots.with(id.0, add).ok_or(WaitsetError::InvalidHandle)?
    }

    /// Arms `endpoint` as a WRITABLE member (TASK-0339): the caller found its queue full and is
    /// told once when it has room. The first arm adds the member; a later one re-arms it.
    pub fn arm_writable(&self, id: WaitsetId, endpoint: u32) -> Result<(), WaitsetError> {
        let arm = |entry: &mut WaitsetEntry| {
            if endpoint & MEMBER_FLAGS != 0 {
                return Err(WaitsetError::InvalidHandle);
            }
            let mine = |m: &u32| member_writable(*m) && member_endpoint(*m) == endpoint;
            if let Some(m) = entry.members.iter_mut().find(|m| mine(m)) {
                *m |= MEMBER_ARMED;
                return Ok(());
            }
            if entry.members.len() >= MAX_WAITSET_MEMBERS {
                return Err(WaitsetError::ResourceExhausted);
            }
            entry.members.push(endpoint | MEMBER_WRITABLE | MEMBER_ARMED);
            Ok(())
        };
        self.slots.with(id.0, arm).ok_or(WaitsetError::InvalidHandle)?
    }

    /// The wait reported member `index`: a writable member's arm is spent (told once).
    pub fn disarm(&self, id: WaitsetId, index: usize) {
        let _ = self.slots.with(id.0, |entry| {
            if let Some(m) = entry.members.get_mut(index) {
                *m &= !MEMBER_ARMED;
            }
        });
    }

    /// Copies the member words of a waitset into `out` and returns how many: a wait works on
    /// its own copy and visits the endpoints without the waitset's lock.
    pub fn members(&self, id: WaitsetId, out: &mut [u32; MAX_WAITSET_MEMBERS]) -> Option<usize> {
        self.slots.with(id.0, |entry| {
            let n = entry.members.len().min(out.len());
            out[..n].copy_from_slice(&entry.members[..n]);
            n
        })
    }

    /// Check whether a waitset exists and is owned by `pid`.
    pub fn owned_by(&self, id: WaitsetId, pid: u32) -> bool {
        self.slots.with(id.0, |entry| entry.owner_pid == pid).unwrap_or(false)
    }

    /// Remove a waitset entirely (called on cap close). No dangling members.
    pub fn free(&self, id: WaitsetId) -> Result<(), WaitsetError> {
        self.slots.remove(id.0).map(|_| ()).ok_or(WaitsetError::InvalidHandle)
    }

    /// Frees every waitset `pid` owns — its exit (TASK-0333 6a). Returns how many.
    pub fn free_owned_by(&self, pid: u32) -> usize {
        self.slots.remove_if(|entry| entry.owner_pid == pid, drop)
    }

    /// Drops `endpoint` from every member list — the endpoint died, and its slot's next
    /// tenant must not wake a waiter that never named it. Returns the lists it left.
    pub fn forget_endpoint(&self, endpoint: u32) -> usize {
        let mut touched = 0;
        self.slots.each(|entry| {
            let before = entry.members.len();
            entry.members.retain(|m| member_endpoint(*m) != endpoint);
            touched += usize::from(entry.members.len() != before);
        });
        touched
    }

    /// Number of live waitsets (the record).
    pub fn len(&self) -> usize {
        self.slots.len()
    }
}

impl fmt::Debug for WaitsetTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaitsetTable").field("len", &self.len()).finish()
    }
}

/// Pure readiness-aggregation: index of the first member for which `is_ready` holds.
///
/// This is the level-ready scan at the heart of `waitset_wait` (RFC-0033 §1). It is a
/// free function so the *aggregation policy* (first-ready, in member order) is unit-tested
/// on the host independently of the router. The syscall passes a closure that queries
/// `router.pending(endpoint)`; here it is any predicate, keeping the logic deterministic.
#[inline]
pub fn first_ready(members: &[u32], is_ready: impl Fn(u32) -> bool) -> Option<usize> {
    members.iter().position(|&ep| is_ready(ep))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_table() -> WaitsetTable {
        WaitsetTable::new()
    }

    /// A waitset's member words, copied out as a wait does.
    fn members(t: &WaitsetTable, id: WaitsetId) -> Option<Vec<u32>> {
        let mut out = [0u32; MAX_WAITSET_MEMBERS];
        t.members(id, &mut out).map(|n| out[..n].to_vec())
    }

    /// TASK-0330 P2: a freed waitset's id names nothing once another waitset has its slot.
    #[test]
    fn test_reject_a_freed_waitset_id_after_its_slot_is_reused() {
        let t = new_table();
        let old = t.alloc(1).unwrap();
        t.free(old).unwrap();
        for _ in 0..MAX_WAITSETS_PER_OWNER {
            t.alloc(2).unwrap();
        }
        assert!(!t.owned_by(old, 1) && !t.owned_by(old, 2));
        assert_eq!(t.add_member(old, 5), Err(WaitsetError::InvalidHandle));
        assert_eq!(t.free(old), Err(WaitsetError::InvalidHandle));
    }

    #[test]
    fn alloc_increments_id_and_tracks_owner() {
        let t = new_table();
        let a = t.alloc(7).unwrap();
        let b = t.alloc(7).unwrap();
        assert_ne!(a, b);
        assert!(t.owned_by(a, 7));
        assert!(t.owned_by(b, 7));
        assert!(!t.owned_by(a, 9));
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn add_member_is_bounded_at_16() {
        let t = new_table();
        let ws = t.alloc(1).unwrap();
        for ep in 0..MAX_WAITSET_MEMBERS as u32 {
            t.add_member(ws, 100 + ep).unwrap();
        }
        assert_eq!(members(&t, ws).unwrap().len(), MAX_WAITSET_MEMBERS);
        // The 17th distinct member is rejected, deterministically, with no partial state.
        assert_eq!(t.add_member(ws, 999), Err(WaitsetError::ResourceExhausted));
        assert_eq!(members(&t, ws).unwrap().len(), MAX_WAITSET_MEMBERS);
    }

    #[test]
    fn add_member_dedups() {
        let t = new_table();
        let ws = t.alloc(1).unwrap();
        t.add_member(ws, 42).unwrap();
        t.add_member(ws, 42).unwrap(); // no-op, still Ok
        t.add_member(ws, 43).unwrap();
        assert_eq!(members(&t, ws).unwrap(), &[42, 43]);
    }

    #[test]
    fn add_member_to_unknown_waitset_rejected() {
        let t = new_table();
        assert_eq!(t.add_member(WaitsetId(123), 1), Err(WaitsetError::InvalidHandle));
    }

    #[test]
    fn test_reject_a_waitset_past_its_owners_share() {
        let t = new_table();
        let first = t.alloc(1).unwrap();
        for _ in 1..MAX_WAITSETS_PER_OWNER {
            t.alloc(1).unwrap();
        }
        assert_eq!(t.alloc(1), Err(WaitsetError::ResourceExhausted));
        // The next process is not refused for it, and a freed one is given again.
        assert!(t.alloc(2).is_ok());
        t.free(first).unwrap();
        assert!(t.alloc(1).is_ok());
        assert_eq!(t.len(), MAX_WAITSETS_PER_OWNER + 1);
    }

    /// A waitset for each of 300 processes: the 65th of the system was refused until 2026-12-28.
    #[test]
    fn the_table_grows_with_the_processes() {
        let t = new_table();
        let ids: Vec<WaitsetId> = (0..300).map(|pid| t.alloc(pid).unwrap()).collect();
        for (pid, &id) in ids.iter().enumerate() {
            assert!(t.owned_by(id, pid as u32));
        }
        assert_eq!(t.free_owned_by(200), 1);
        assert!(!t.owned_by(ids[200], 200) && t.len() == 299);
    }

    #[test]
    fn free_removes_entry_and_is_idempotent_via_error() {
        let t = new_table();
        let ws = t.alloc(1).unwrap();
        t.free(ws).unwrap();
        assert!(members(&t, ws).is_none());
        assert!(!t.owned_by(ws, 1));
        // Double free reports InvalidHandle (no panic, no dangling state).
        assert_eq!(t.free(ws), Err(WaitsetError::InvalidHandle));
    }

    #[test]
    fn freeing_one_does_not_disturb_others() {
        let t = new_table();
        let a = t.alloc(1).unwrap();
        let b = t.alloc(2).unwrap();
        t.add_member(b, 5).unwrap();
        t.free(a).unwrap();
        assert!(members(&t, a).is_none());
        assert_eq!(members(&t, b).unwrap(), &[5]);
        assert!(t.owned_by(b, 2));
    }

    /// TASK-0339: a sender's member is added armed, re-armed in place, spent by a report, and
    /// distinct from a receiver's member of the same endpoint.
    #[test]
    fn a_writable_member_is_armed_once_and_rearmed_in_place() {
        let t = new_table();
        let ws = t.alloc(1).unwrap();
        t.add_member(ws, 7).unwrap();
        t.arm_writable(ws, 7).unwrap();
        let m = members(&t, ws).unwrap();
        assert_eq!(m.len(), 2, "a receiver's and a sender's member are two");
        assert!(!member_writable(m[0]) && member_writable(m[1]) && member_armed(m[1]));
        assert_eq!(member_endpoint(m[1]), 7);
        t.disarm(ws, 1);
        assert!(!member_armed(members(&t, ws).unwrap()[1]), "a report spends the arm");
        t.arm_writable(ws, 7).unwrap();
        assert_eq!(members(&t, ws).unwrap().len(), 2, "re-arming adds nothing");
        assert!(member_armed(members(&t, ws).unwrap()[1]));
        t.disarm(ws, 0);
        assert_eq!(members(&t, ws).unwrap()[0], 7, "a receiver's member has no arm to spend");
    }

    /// A dead endpoint leaves every list in both interests.
    #[test]
    fn forget_endpoint_drops_a_writable_member_too() {
        let t = new_table();
        let ws = t.alloc(1).unwrap();
        t.add_member(ws, 9).unwrap();
        t.arm_writable(ws, 9).unwrap();
        t.arm_writable(ws, 10).unwrap();
        assert_eq!(t.forget_endpoint(9), 1);
        let m = members(&t, ws).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(member_endpoint(m[0]), 10);
    }

    /// An endpoint id that collides with the member flags is refused in either interest.
    #[test]
    fn test_reject_an_endpoint_id_in_the_flag_bits() {
        let t = new_table();
        let ws = t.alloc(1).unwrap();
        assert_eq!(t.add_member(ws, MEMBER_ARMED | 3), Err(WaitsetError::InvalidHandle));
        assert_eq!(t.arm_writable(ws, MEMBER_WRITABLE | 3), Err(WaitsetError::InvalidHandle));
        assert!(members(&t, ws).unwrap().is_empty());
    }

    #[test]
    fn first_ready_returns_first_in_member_order() {
        let members = [10u32, 20, 30];
        // none ready
        assert_eq!(first_ready(&members, |_| false), None);
        // only the last
        assert_eq!(first_ready(&members, |ep| ep == 30), Some(2));
        // first wins when several are ready (deterministic order, not arrival)
        assert_eq!(first_ready(&members, |ep| ep == 20 || ep == 30), Some(1));
        // empty set is never ready
        assert_eq!(first_ready(&[], |_| true), None);
    }
}
