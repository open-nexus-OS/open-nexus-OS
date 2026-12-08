// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an exhausted budget is an event for the supervisor (RFC-0120 amendment 2026-12-07,
//! TASK-0365 P4). The holder of a right binds a sink to it (`watch`); when a reservation bound
//! from a right BELOW it runs out, every watched ancestor is owed one notice — the watched
//! right's child on the way down, the reservation, and its run-outs since it was bound. The walk
//! starts at the PARENT of the reservation's right and goes to the root: a holder never hears
//! of what it bound from its own right itself, and a watch a child sets on its own right (or on
//! one it derived) takes nothing from the watchers above it.
//!
//! One notice per episode: a reservation that runs out after a period in which it did not owes
//! one; further periods that run out in a row only count. The count is the truth and the notice
//! a wake: a sink that could not take one is owed it again (`owe_again`), and a watcher reads
//! the count's difference, never the number of frames.
//! OWNERS: @kernel-team
//! PUBLIC API: TimeRights::{watch, watched, unwatch_sink, ran_out, take_notice, owe_again}, Notice,
//!   OP_BUDGET_EXHAUSTED, encode_budget_exhausted, decode_budget_exhausted
//! DEPENDS_ON: core
//! INVARIANTS: only a sink bound to a strict ancestor of a reservation's right is owed its
//!   notice; at most one notice per watcher per episode; nothing here allocates; every walk is
//!   at most `DEPTH_MAX` steps
//! TEST_COVERAGE: tests/watch.rs (the episode rule, every watched ancestor,
//!   `test_reject_a_child_watches_its_own_exhaustion_away`, `test_reject_watch_of_a_revoked_right`,
//!   the frame's codec)

use super::{ReservationId, RightId, TimeRightError, TimeRights, DEPTH_MAX};

/// The op byte of the frame a watcher's endpoint receives. Payload: `op: u8, task: u32le,
/// run_outs: u32le, right: u64le` — the task whose reservation ran out, that reservation's
/// run-outs since it was bound, and the watched right's child it lies under (the kernel's name
/// for it: equal for one right while it stands).
pub const OP_BUDGET_EXHAUSTED: u8 = 0x74;

/// The frame's length.
const FRAME_LEN: usize = 17;

/// One `OP_BUDGET_EXHAUSTED` frame.
#[must_use]
pub fn encode_budget_exhausted(task: u32, run_outs: u32, right: RightId) -> [u8; FRAME_LEN] {
    let mut f = [0u8; FRAME_LEN];
    f[0] = OP_BUDGET_EXHAUSTED;
    f[1..5].copy_from_slice(&task.to_le_bytes());
    f[5..9].copy_from_slice(&run_outs.to_le_bytes());
    f[9..17].copy_from_slice(&right.to_raw().to_le_bytes());
    f
}

/// Decodes one frame: `(task, run_outs, right)`. `None` for anything else on the endpoint.
#[must_use]
pub fn decode_budget_exhausted(frame: &[u8]) -> Option<(u32, u32, u64)> {
    if frame.len() != FRAME_LEN || frame[0] != OP_BUDGET_EXHAUSTED {
        return None;
    }
    let task = u32::from_le_bytes(frame[1..5].try_into().ok()?);
    let run_outs = u32::from_le_bytes(frame[5..9].try_into().ok()?);
    let right = u64::from_le_bytes(frame[9..17].try_into().ok()?);
    Some((task, run_outs, right))
}

/// A notice owed to a watcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notice {
    /// What the watcher bound (the kernel: its endpoint).
    pub sink: u32,
    /// The watched right's child on the way down to the reservation's right.
    pub child: RightId,
    /// The reservation that ran out.
    pub reservation: ReservationId,
    /// Its budgets that ran out since it was bound.
    pub run_outs: u32,
    /// The watched right's depth (which bit of the reservation's debt this notice settles).
    depth: u8,
}

impl<const R: usize, const V: usize, const H: usize> TimeRights<R, V, H> {
    /// Binds `sink` (non-zero; 0 ends the watch) to `right`: budgets that run out below it are
    /// owed there. One sink per right — a new one replaces the old.
    pub fn watch(&mut self, right: RightId, sink: u32) -> Result<(), TimeRightError> {
        let n = self.alive(right).ok_or(TimeRightError::Revoked)?;
        self.nodes[n].watch = sink;
        Ok(())
    }

    /// How many rights are watched now.
    #[must_use]
    pub fn watched(&self) -> usize {
        self.nodes.iter().filter(|n| n.live && n.watch != 0).count()
    }

    /// `sink` is gone: every watch that named it ends. Returns how many did.
    pub fn unwatch_sink(&mut self, sink: u32) -> usize {
        let mut ended = 0;
        for node in self.nodes.iter_mut().filter(|n| sink != 0 && n.watch == sink) {
            node.watch = 0;
            ended += 1;
        }
        ended
    }

    /// The reservation's budget ran out under its holder (the caller enforces the budget and
    /// says so once per period). Counted always; `Ok(true)` when a notice became owed — the
    /// start of an episode with a watched right above.
    pub fn ran_out(&mut self, id: ReservationId, now: u64) -> Result<bool, TimeRightError> {
        let slot = self.standing(id, now)?;
        let r = &mut self.reservations[slot];
        r.run_outs = r.run_outs.saturating_add(1);
        let fresh = !r.out && !r.before;
        r.out = true;
        if !fresh {
            return Ok(false);
        }
        let mut owed = 0u8;
        let mut at = self.nodes[r.right.slot()].parent;
        for _ in 0..DEPTH_MAX {
            let Some(parent) = at else { break };
            let node = &self.nodes[parent.slot()];
            if node.watch != 0 {
                owed |= 1 << node.depth;
            }
            at = node.parent;
        }
        self.reservations[slot].owed |= owed;
        Ok(owed != 0)
    }

    /// The next notice owed, taken off the books. A debt whose watch ended or whose right was
    /// revoked meanwhile is dropped here.
    pub fn take_notice(&mut self) -> Option<Notice> {
        for slot in 0..V {
            while self.reservations[slot].live && self.reservations[slot].owed != 0 {
                let r = self.reservations[slot];
                let depth = r.owed.trailing_zeros() as u8;
                self.reservations[slot].owed &= !(1 << depth);
                if self.alive(r.right).is_none() {
                    self.reservations[slot].owed = 0;
                    break;
                }
                let Some((sink, child)) = self.watcher_at(r.right, depth) else { continue };
                let reservation = ReservationId { slot: slot as u16, gen: r.gen };
                return Some(Notice { sink, child, reservation, run_outs: r.run_outs, depth });
            }
        }
        None
    }

    /// The sink bound to `right`'s ancestor at `depth`, and that ancestor's child on the way.
    fn watcher_at(&self, right: RightId, depth: u8) -> Option<(u32, RightId)> {
        let mut child = right;
        for _ in 0..DEPTH_MAX {
            let parent = self.nodes[child.slot()].parent?;
            let node = &self.nodes[parent.slot()];
            if node.depth == depth {
                return (node.watch != 0).then_some((node.watch, child));
            }
            child = parent;
        }
        None
    }

    /// The sink could not take `notice`: it is owed again (while its reservation stands).
    pub fn owe_again(&mut self, notice: &Notice) {
        if let Ok(slot) = self.reservation(notice.reservation) {
            self.reservations[slot].owed |= 1 << notice.depth;
        }
    }
}
