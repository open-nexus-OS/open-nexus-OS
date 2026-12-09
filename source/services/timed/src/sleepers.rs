// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The sleepers `OP_SLEEP_UNTIL` holds (TASK-0370 P0): a sleep is answered when its
//! (coalesced) deadline fires — the service loop's one one-shot timer is armed at the earliest
//! wake — never from a spin on the clock. Bounded: a sleeper past the bound is refused at
//! once, the caller keeps its answer. Pure bookkeeping, host-tested; the OS glue owns the reply
//! capabilities it stores here.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below; QEMU `SELFTEST: timed …` sleep probes

/// Sleepers held at once (each holds a reply capability until its wake).
pub const MAX_SLEEPERS: usize = 32;

/// One held sleep: when it wakes, the nonce it is answered under, and who is answered.
struct Sleeper<T> {
    wake_ns: u64,
    nonce: u32,
    who: T,
}

/// The held sleeps, unordered (the bound is small; a scan is cheaper than an order).
pub struct Sleepers<T> {
    held: [Option<Sleeper<T>>; MAX_SLEEPERS],
}

impl<T> Default for Sleepers<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Sleepers<T> {
    /// Nobody sleeps.
    pub fn new() -> Self {
        Self { held: core::array::from_fn(|_| None) }
    }

    /// Holds a sleep until `wake_ns`. At the bound the sleeper is handed back, to be refused.
    pub fn hold(&mut self, wake_ns: u64, nonce: u32, who: T) -> Result<(), T> {
        match self.held.iter_mut().find(|slot| slot.is_none()) {
            Some(slot) => {
                *slot = Some(Sleeper { wake_ns, nonce, who });
                Ok(())
            }
            None => Err(who),
        }
    }

    /// The earliest wake held, `None` when nobody sleeps (the timer is disarmed).
    pub fn next_wake(&self) -> Option<u64> {
        self.held.iter().flatten().map(|s| s.wake_ns).min()
    }

    /// Hands every sleeper whose wake `now_ns` has reached to `wake` (nonce, who) and lets it
    /// go; returns how many woke.
    pub fn wake_due(&mut self, now_ns: u64, mut wake: impl FnMut(u32, T)) -> usize {
        let mut woke = 0;
        for slot in &mut self.held {
            if slot.as_ref().is_some_and(|s| s.wake_ns <= now_ns) {
                if let Some(s) = slot.take() {
                    wake(s.nonce, s.who);
                    woke += 1;
                }
            }
        }
        woke
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleeper_wakes_at_its_deadline_and_not_before() {
        let mut s = Sleepers::new();
        assert_eq!(s.hold(100, 7, 'a'), Ok(()));
        assert_eq!(s.next_wake(), Some(100));
        let mut woke = alloc::vec::Vec::new();
        assert_eq!(s.wake_due(99, |n, w| woke.push((n, w))), 0);
        assert_eq!(s.wake_due(100, |n, w| woke.push((n, w))), 1);
        assert_eq!(woke, [(7, 'a')]);
        assert_eq!(s.next_wake(), None);
    }

    #[test]
    fn the_earliest_wake_arms_and_one_fire_wakes_all_due() {
        let mut s = Sleepers::new();
        for (wake, nonce) in [(300, 3), (100, 1), (200, 2)] {
            assert!(s.hold(wake, nonce, nonce).is_ok());
        }
        assert_eq!(s.next_wake(), Some(100));
        let mut woke = alloc::vec::Vec::new();
        assert_eq!(s.wake_due(250, |n, _| woke.push(n)), 2);
        woke.sort_unstable();
        assert_eq!(woke, [1, 2]);
        assert_eq!(s.next_wake(), Some(300));
    }

    #[test]
    fn test_reject_a_sleeper_past_the_bound() {
        let mut s = Sleepers::new();
        for i in 0..MAX_SLEEPERS {
            assert!(s.hold(1_000, i as u32, i).is_ok());
        }
        assert_eq!(s.hold(1_000, 99, 99), Err(99));
        // A wake frees a place again.
        assert_eq!(s.wake_due(1_000, |_, _| {}), MAX_SLEEPERS);
        assert!(s.hold(2_000, 1, 1).is_ok());
    }
}
