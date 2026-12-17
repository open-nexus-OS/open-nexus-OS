// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The callers `OP_AWAIT_WALLTIME` holds (RFC-0131): each is answered exactly once —
//! when the clock is on the source it wants (any source, or one named), or when its own deadline
//! fires, whichever comes first. A caller that need not wait (its want holds already, the
//! deadline is past) is never held. Bounded: past the bound the caller is refused at once. Pure
//! bookkeeping, host-tested; the OS glue owns the reply capabilities it stores here. The sibling
//! of `sleepers`.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/awaiters.rs

use crate::protocol::{MAX_AWAITERS, MAX_AWAIT_NS, STATUS_INVALID_ARGS, STATUS_OVER_LIMIT};
use crate::wall::Source;

/// Why an await is refused.
#[must_use = "a refused await must be answered with its status"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwaitReject {
    /// The deadline lies more than `MAX_AWAIT_NS` ahead.
    BeyondBound,
    /// `MAX_AWAITERS` callers are held already.
    OverLimit,
}

impl AwaitReject {
    /// The wire status the await is answered with.
    pub const fn status(self) -> u8 {
        match self {
            Self::BeyondBound => STATUS_INVALID_ARGS,
            Self::OverLimit => STATUS_OVER_LIMIT,
        }
    }
}

/// What to do with an await that just arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Answer now with the state as it is: the want holds already, or the deadline is past.
    AtOnce,
    /// Hold the caller until its want holds or its deadline.
    Hold,
    Refuse(AwaitReject),
}

/// Whether a clock on `current` (`None`: unset) is what an awaiter wanting `want` waits for:
/// `None` wants any anchor, a named source wants the clock's current source to be exactly it.
pub fn satisfied(current: Option<Source>, want: Option<Source>) -> bool {
    match want {
        None => current.is_some(),
        Some(wanted) => current == Some(wanted),
    }
}

/// One held await: its deadline, the source it wants, the nonce it is answered under, and who
/// is answered.
struct Awaiter<T> {
    deadline_ns: u64,
    want: Option<Source>,
    nonce: u32,
    who: T,
}

/// The held awaits, unordered (the bound is small; a scan is cheaper than an order).
pub struct Awaiters<T> {
    held: [Option<Awaiter<T>>; MAX_AWAITERS],
}

impl<T> Default for Awaiters<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Awaiters<T> {
    /// Nobody waits.
    pub fn new() -> Self {
        Self { held: core::array::from_fn(|_| None) }
    }

    /// Decides an await for `want` with `deadline_ns`, arriving at `now_ns`, while the clock is
    /// on `current`. The bound on the deadline is judged first: it is a bound on the input.
    pub fn verdict(
        &self,
        current: Option<Source>,
        want: Option<Source>,
        deadline_ns: u64,
        now_ns: u64,
    ) -> Verdict {
        if deadline_ns > now_ns.saturating_add(MAX_AWAIT_NS) {
            Verdict::Refuse(AwaitReject::BeyondBound)
        } else if satisfied(current, want) || deadline_ns <= now_ns {
            Verdict::AtOnce
        } else if self.held.iter().all(Option::is_some) {
            Verdict::Refuse(AwaitReject::OverLimit)
        } else {
            Verdict::Hold
        }
    }

    /// Holds a caller until the clock is on `want` or `deadline_ns` comes. At the bound the
    /// caller is handed back, to be refused.
    pub fn hold(
        &mut self,
        deadline_ns: u64,
        want: Option<Source>,
        nonce: u32,
        who: T,
    ) -> Result<(), T> {
        match self.held.iter_mut().find(|slot| slot.is_none()) {
            Some(slot) => {
                *slot = Some(Awaiter { deadline_ns, want, nonce, who });
                Ok(())
            }
            None => Err(who),
        }
    }

    /// Nobody is held.
    pub fn is_empty(&self) -> bool {
        self.held.iter().all(Option::is_none)
    }

    /// The earliest deadline held, `None` when nobody waits (nothing to arm).
    pub fn next_deadline(&self) -> Option<u64> {
        self.held.iter().flatten().map(|a| a.deadline_ns).min()
    }

    /// The clock is on `current`: hands every held caller whose want that satisfies to `answer`
    /// (nonce, who) and lets it go; returns how many.
    pub fn take_satisfied(&mut self, current: Option<Source>, answer: impl FnMut(u32, T)) -> usize {
        self.take_where(|a| satisfied(current, a.want), answer)
    }

    /// Hands every caller whose deadline `now_ns` has reached to `answer` (nonce, who) and lets
    /// it go, whatever the clock's source; returns how many.
    pub fn take_due(&mut self, now_ns: u64, answer: impl FnMut(u32, T)) -> usize {
        self.take_where(|a| a.deadline_ns <= now_ns, answer)
    }

    /// The one way out of the set: a slot is emptied as its caller is handed over, so nobody is
    /// answered twice.
    fn take_where(
        &mut self,
        leaves: impl Fn(&Awaiter<T>) -> bool,
        mut answer: impl FnMut(u32, T),
    ) -> usize {
        let mut taken = 0;
        for slot in &mut self.held {
            if slot.as_ref().is_some_and(&leaves) {
                if let Some(a) = slot.take() {
                    answer(a.nonce, a.who);
                    taken += 1;
                }
            }
        }
        taken
    }
}
