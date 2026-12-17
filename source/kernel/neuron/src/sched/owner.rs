// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: who holds a task's scheduling record — the owner word (TASK-0363 P2 S2) — and the
//! one thing decided from the word alone: where a purge looks for the task (TASK-0330 P11).
//! Pure: the word is a value here, the record's atomic and the queue locks are the caller's
//! (`sched::record`, `sched::purge`), so every rule runs on the host.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `owner_tests.rs` (host): the encoding, who may touch the frame, the hart a
//!   word names, the purge's looks and their bound
//! INVARIANTS: the word stops naming hart `h` only inside a hold of `h`'s queue lock, the new
//!   word stored before that lock is released; it starts naming `h` only inside a hold of `h`'s
//!   lock with the task already in `h`'s queues or current. So a hart that holds `h`'s lock and
//!   reads a word naming `h` knows the task is on `h` or on no hart, and on no other. `Free` is
//!   queued only under the thread's lock.

/// Who holds a task's scheduling record — its saved frame (TASK-0363 P2 S2): nobody, a hart's
/// queue, or the hart that runs it. Changed only where the task's queue state changes, under that
/// hart's queue lock: an enqueue makes it `Queued(h)`, a pick or a steal `Running(h)`, a park
/// `Queued(home)`, a switch away without a requeue (a block, an exit) `Free`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// Neither queued nor running: blocked, new, exited — its frame by `Record`'s free-task rule.
    Free,
    Queued(u16),
    Running(u16),
}

impl Owner {
    /// The record's word: the state in the high half, the hart in the low.
    pub const fn encode(self) -> u32 {
        match self {
            Self::Free => 0,
            Self::Queued(h) => (1 << 16) | h as u32,
            Self::Running(h) => (2 << 16) | h as u32,
        }
    }

    /// The state a record's word holds; `None` for a word no `encode` wrote.
    pub const fn decode(raw: u32) -> Option<Self> {
        let h = (raw & 0xffff) as u16;
        match raw >> 16 {
            0 if h == 0 => Some(Self::Free),
            1 => Some(Self::Queued(h)),
            2 => Some(Self::Running(h)),
            _ => None,
        }
    }

    /// Whether hart `hart` may read or write the frame: a free task's (no hart holds it), or the
    /// one this hart runs. A queued task's frame is its queue's hart's to take — written before
    /// the enqueue, read after the pick, by nobody in between.
    pub const fn may_touch(self, hart: u16) -> bool {
        match self {
            Self::Free => true,
            Self::Running(h) => h == hart,
            Self::Queued(_) => false,
        }
    }

    /// The hart whose queues or current hold the task; `None` for a free one.
    pub const fn hart(self) -> Option<u16> {
        match self {
            Self::Free => None,
            Self::Queued(h) | Self::Running(h) => Some(h),
        }
    }

    /// Whether the word names hart `hart` — the hart, not the state: under `hart`'s queue lock
    /// a pick may have turned `Queued(hart)` into `Running(hart)`, and the task is there still.
    pub const fn names(self, hart: u16) -> bool {
        matches!(self.hart(), Some(h) if h == hart)
    }
}

/// The looks a purge follows a moving word for. A task moves by a steal or by running and
/// being queued again — a look per move; past these the purge walks every hart.
pub const PURGE_LOOKS: usize = 4;

/// What a purge by the owner word did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purged {
    /// The word read `Free`: no queue holds the task, no lock was taken.
    Nothing,
    /// Hart `.0` held it, by its word under that hart's queue lock: purged there, the word freed.
    On(u16),
    /// Not decided by the word — no record, a word no `encode` wrote, or one that moved at
    /// every look: the caller walks every hart.
    Walk,
}

/// Purges one task by its owner word. `read` reads the word (`None`: the task has no record, or
/// its word is none `encode` wrote). `under(h)` takes hart `h`'s queue lock — that one alone —
/// and reads the word again in the hold: if it still names `h` ([`Owner::names`]) it purges the
/// task there, stores `Free` and answers `true`; else it changes nothing and answers `false`,
/// and the word is looked at again. Never two queue locks at once; a free word takes none.
pub fn purge_by_word(
    read: impl Fn() -> Option<Owner>,
    mut under: impl FnMut(u16) -> bool,
) -> Purged {
    for _ in 0..PURGE_LOOKS {
        let Some(owner) = read() else { return Purged::Walk };
        let Some(hart) = owner.hart() else { return Purged::Nothing };
        if under(hart) {
            return Purged::On(hart);
        }
    }
    Purged::Walk
}

#[cfg(test)]
#[path = "owner_tests.rs"]
mod tests;
