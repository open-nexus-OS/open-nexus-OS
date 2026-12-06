// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the one deadline walk's decision for a blocked task (TASK-0363 P6/P7) — expired,
//! pending until when, or untimed — and the walk's gate, the earliest pending deadline. Pure and
//! host-tested; the walk (`syscall::api::expire_deadlines`) only acts on it. The deadline a wait
//! carries is read by `task::BlockReason::deadline_ns`, an exhaustive match: receive, send,
//! waitset and fence carry one, every other kind is untimed, and a new kind is decided there at
//! compile time. With it every decision about a hart's timer: what it arms going to sleep
//! (TASK-0363 P8: its own deadlines, never another hart's), at a dispatch, inside a syscall
//! and after a delivery — one rule over its own floor ([`dispatch_arm`]); `core/trap/runtime.rs`
//! only acts on it.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: below (host); `SELFTEST: wait deadline ok` (QEMU, a waitset's and a fence's)

/// What the deadline walk does with one blocked task at `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadlineVerdict {
    /// No deadline: the walk leaves it, and it does not bound the walk's gate.
    Untimed,
    /// Pending until this time: the earliest of these is the next walk's gate.
    Pending(u64),
    /// Passed: the walk takes the task out of its wait and wakes it (it returns `TimedOut`).
    Expired,
}

/// The decision for a wait carrying `deadline` (`None`: its kind has none, or it is not
/// blocked; `Some(0)`: none asked for — wait forever). A deadline is passed AT its time
/// (`now >= deadline`), so the walk the gate admits at that very time finds it: a gate equal to
/// a pending deadline can never skip it. A wait its thread is still preparing (`blocked` false:
/// it blocks under no kernel lock, TASK-0330 P2) is pending at its deadline whatever the clock
/// says — only a blocked task can be taken out of its wait, and its hart commits or abandons
/// the wait at once: the walk that finds it blocked delivers it, and until then its deadline
/// keeps the gate.
pub const fn deadline_verdict(deadline: Option<u64>, now: u64, blocked: bool) -> DeadlineVerdict {
    match deadline {
        None | Some(0) => DeadlineVerdict::Untimed,
        Some(d) if blocked && now >= d => DeadlineVerdict::Expired,
        Some(d) => DeadlineVerdict::Pending(d),
    }
}

impl DeadlineVerdict {
    /// The deadline the walk's bounds keep for this wait: the earliest of these is the walk's
    /// gate after it ran (`trap::own_deadlines`), and its hart's own floor.
    pub const fn pending(self) -> Option<u64> {
        match self {
            Self::Pending(d) => Some(d),
            Self::Untimed | Self::Expired => None,
        }
    }
}

/// What a hart going to sleep writes into its timer (TASK-0363 P8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SleepArm {
    /// When the timer fires (ns).
    pub at: u64,
    /// It is the safety net (or the boot hart's heartbeat), not a deadline.
    pub net: bool,
}

/// The sleep arm of a hart whose own deadlines start at `own` (the earliest deadline of a task
/// that blocked on it or a timer cap armed on it — a lower bound, `u64::MAX`: none) and whose
/// net falls due at `net`: the own deadline when it comes first, else the net; `now` when either
/// is already due — a look became due between the idle check and here, and writing the timer to
/// the future would clear the interrupt pending for it. A hart arms only its own deadlines:
/// another hart's are that hart's (no backstop that wakes two harts for one deadline).
pub const fn sleep_arm(now: u64, own: u64, net: u64) -> SleepArm {
    if own <= now || net <= now {
        SleepArm { at: now, net: false }
    } else if own < net {
        SleepArm { at: own, net: false }
    } else {
        SleepArm { at: net, net: true }
    }
}

/// What a hart writes into its timer as user code runs next (TASK-0330 P4), in one unit with
/// `now`: the preemption tick `tick`, never later than its own deadlines starting at `own` (the
/// lower bound the sleep arm reads; `u64::MAX`: none) — `now` when one is already due, so the
/// interrupt fires in the user code, whose handler delivers it. Before, every dispatch wrote the
/// tick and left a due deadline out: a hart that switched tasks faster than the tick (two tasks
/// in an IPC exchange, each switch through the scheduler loop) never took its timer interrupt,
/// and no timer cap or deadline was delivered while it stayed busy — 6 s on one hart.
pub const fn dispatch_arm(now: u64, tick: u64, own: u64) -> u64 {
    if own <= now {
        now
    } else if own < tick {
        own
    } else {
        tick
    }
}

/// What an arm writes (2026-11-30): the timer, and the hart's shadow of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arm {
    /// When the timer fires.
    pub at: u64,
    /// The pending deadline the timer is at or before from this write on (0: none): a later arm
    /// for a deadline at or after it is spared.
    pub shadow: u64,
}

/// Whether an arm for `deadline` is spared: the shadow is pending and at most `deadline`
/// (ADR-0052 earliest-wins). Every write keeps the timer at or before a pending shadow, so the
/// spared arm's deadline is covered; an elapsed shadow covers nothing.
pub const fn shadow_spares(now: u64, deadline: u64, shadow: u64) -> bool {
    shadow > now && shadow <= deadline
}

/// The arm for `deadline` inside a syscall, in one unit with `now`: `None` when the shadow
/// spares it; else the deadline, never later than the preemption bound `tick` nor than the
/// hart's own deadlines starting at `own` (`now` when one is due — [`dispatch_arm`]'s rule).
/// The shadow becomes the earlier of the deadline and a pending own one. Before, this arm
/// decided from the shadow alone: with it 0, elapsed or later it wrote `min(deadline, tick)`
/// over a timer a dispatch had set to the own floor, and a blocked task's timeout ran late by
/// up to the tick.
pub const fn wakeup_arm(now: u64, deadline: u64, tick: u64, shadow: u64, own: u64) -> Option<Arm> {
    if shadow_spares(now, deadline, shadow) {
        return None;
    }
    let bound = if deadline < tick { deadline } else { tick };
    let shadow = if own > now && own < deadline { own } else { deadline };
    Some(Arm { at: dispatch_arm(now, bound, own), shadow })
}

/// The arm after a delivery, in one unit with `now`: the preemption bound `tick`, never later
/// than the hart's own deadlines starting at `own`, `now` when one is due — a deadline that
/// passed between the walk's clock and this one, a walk skipped as busy, an expired waiter
/// past the walk's bound: the next trap serves it. The shadow is the own floor while pending.
/// Before, a due floor armed a fallback: the hart looked again at the tick.
pub const fn rearm(now: u64, tick: u64, own: u64) -> Arm {
    let shadow = if own > now && own != u64::MAX { own } else { 0 };
    Arm { at: dispatch_arm(now, tick, own), shadow }
}

/// The next deadline of a periodic timer of `interval` that fell due at `deadline` and is
/// delivered at `now` (`deadline <= now`), and the whole periods that passed after `deadline`:
/// drift-free on its own phase and ahead of `now` — a timer delivered late fires once, says how
/// many periods it stands for, and skips them; one frame per period kept a 5 ms cadence trailing
/// its deadline by 0.8-6 s on one busy hart (2026-11-26). `interval` 0 (a one-shot): unchanged.
pub const fn periodic_rearm(deadline: u64, interval: u64, now: u64) -> (u64, u64) {
    if interval == 0 {
        return (deadline, 0);
    }
    let behind = now.saturating_sub(deadline) / interval;
    (deadline.saturating_add(interval.saturating_mul(behind.saturating_add(1))), behind)
}

/// The next id due at `now` out of `queue` — a deadline to the ids armed for it, in arming
/// order: the earliest deadline's first id, the deadline's entry gone with its last. `None`:
/// nothing is due. One id a call, so a delivery holds the timer table for one send and one
/// wake however many timers fire together (TASK-0330 P10); an id its caller re-arms ahead of
/// `now` ([`periodic_rearm`]) is not met again at the same `now`.
pub fn pop_due<T>(
    queue: &mut alloc::collections::BTreeMap<u64, alloc::vec::Vec<T>>,
    now: u64,
) -> Option<T> {
    loop {
        let mut first = queue.first_entry().filter(|entry| *entry.key() <= now)?;
        let ids = first.get_mut();
        let id = if ids.is_empty() { None } else { Some(ids.remove(0)) };
        if ids.is_empty() {
            first.remove();
        }
        if id.is_some() {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        deadline_verdict, dispatch_arm, periodic_rearm, pop_due, rearm, sleep_arm, wakeup_arm, Arm,
        DeadlineVerdict, SleepArm,
    };

    /// TASK-0330 P10: timers due together are taken one a call — earliest deadline first, a
    /// deadline's ids as they were armed — and a periodic one, re-armed ahead of `now`, once.
    #[test]
    fn due_timers_are_taken_one_a_call_in_deadline_then_arming_order() {
        let mut queue = alloc::collections::BTreeMap::new();
        queue.insert(300u64, alloc::vec![7u32]);
        queue.insert(100, alloc::vec![3, 1]);
        queue.insert(9_000, alloc::vec![5]);
        queue.insert(50, alloc::vec::Vec::new());
        let now = 5_000;
        let mut order = alloc::vec::Vec::new();
        while let Some(id) = pop_due(&mut queue, now) {
            order.push(id);
            if id == 3 {
                // A periodic timer's re-arm, on its own phase ahead of `now`.
                let (next, _) = periodic_rearm(100, 1_000, now);
                queue.entry(next).or_default().push(id);
            }
        }
        assert_eq!(order, [3, 1, 7]);
        assert_eq!(queue.keys().copied().collect::<alloc::vec::Vec<_>>(), [5_100, 9_000]);
    }

    #[test]
    fn test_reject_a_timer_not_yet_due() {
        let mut queue = alloc::collections::BTreeMap::new();
        queue.insert(100u64, alloc::vec![1u32]);
        assert_eq!(pop_due(&mut queue, 99), None);
        assert_eq!(pop_due(&mut queue, 100), Some(1));
        assert_eq!(pop_due(&mut queue, u64::MAX), None);
    }

    /// ADR-0052: an arm programs the timer, a later one is spared, an earlier one moves it.
    #[test]
    fn a_later_arm_is_spared_and_an_earlier_one_moves_the_timer() {
        let (now, tick, none) = (1_000, 11_000, u64::MAX);
        assert_eq!(wakeup_arm(now, 9_000, tick, 0, none), Some(Arm { at: 9_000, shadow: 9_000 }));
        assert_eq!(wakeup_arm(now, 9_500, tick, 9_000, none), None);
        assert_eq!(wakeup_arm(now, 9_000, tick, 9_000, none), None);
        assert_eq!(
            wakeup_arm(now, 4_000, tick, 9_000, none),
            Some(Arm { at: 4_000, shadow: 4_000 })
        );
        // Past the tick, the timer stays at the tick and the shadow keeps the deadline.
        assert_eq!(wakeup_arm(now, 90_000, tick, 0, none), Some(Arm { at: tick, shadow: 90_000 }));
    }

    /// Hole B (2026-11-30): a dispatch set the timer to the own floor; the shadow is 0, elapsed
    /// or later; an arm for a later deadline must not move the timer past that floor.
    #[test]
    fn test_reject_an_arm_that_passes_the_own_floor() {
        let (now, tick, own) = (1_000, 11_000, 3_000);
        for shadow in [0, 500, now, 8_000, u64::MAX] {
            for deadline in [3_001, 8_000, tick, 90_000] {
                if let Some(arm) = wakeup_arm(now, deadline, tick, shadow, own) {
                    assert_eq!(arm.at, own, "shadow={shadow} deadline={deadline}");
                    assert_eq!(arm.shadow, own);
                }
            }
        }
        // A floor already due (or a walk running, read as now): the timer fires at once.
        for own in [0, 999, now] {
            let arm = wakeup_arm(now, 8_000, tick, 0, own);
            assert_eq!(arm, Some(Arm { at: now, shadow: 8_000 }));
        }
        // Never later than the deadline, the tick or the floor, whatever the shadow says.
        for shadow in [0, 500, 2_000, 7_000] {
            for deadline in [1, now, 2_500, 6_000, 20_000] {
                for own in [1, now, 2_000, 5_000, 15_000, u64::MAX] {
                    let Some(arm) = wakeup_arm(now, deadline, tick, shadow, own) else {
                        assert!(shadow > now && shadow <= deadline);
                        continue;
                    };
                    assert!(arm.at <= deadline.max(now) && arm.at <= tick);
                    assert!(arm.at <= own.max(now));
                    assert!(arm.shadow <= now || arm.at <= arm.shadow);
                }
            }
        }
    }

    /// Hole A (2026-11-30): after a delivery whose clock a deadline passed, the re-arm is
    /// `now`, not the tick; a pending floor is armed and shadowed, none leaves the tick.
    #[test]
    fn test_reject_a_rearm_that_leaves_a_due_floor_to_the_tick() {
        let (now, tick) = (5_000, 15_000);
        for own in [0, 1, 4_999, now] {
            assert_eq!(rearm(now, tick, own), Arm { at: now, shadow: 0 });
        }
        assert_eq!(rearm(now, tick, 9_000), Arm { at: 9_000, shadow: 9_000 });
        assert_eq!(rearm(now, tick, 40_000), Arm { at: tick, shadow: 40_000 });
        assert_eq!(rearm(now, tick, u64::MAX), Arm { at: tick, shadow: 0 });
    }

    /// One hart of the model: its clock, its timer and shadow, its own pending deadlines (a
    /// bit per entry of `DEADLINES`), and whether user code runs.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct Hart {
        now: u64,
        compare: u64,
        shadow: u64,
        floor: u8,
        user: bool,
    }

    const TICK: u64 = 4;
    const NET: u64 = 6;
    const DEADLINES: [u64; 4] = [2, 3, 5, 7];
    const END: u64 = 9;

    impl Hart {
        fn own(&self) -> u64 {
            let pending = DEADLINES.iter().enumerate().filter(|(i, _)| self.floor & (1 << i) != 0);
            pending.map(|(_, &d)| d).min().unwrap_or(u64::MAX)
        }

        /// `trap::arm_wakeup` for `DEADLINES[i]`, the floor read as `own`.
        fn arm(mut self, i: usize, own: u64) -> Self {
            let tick = self.now + TICK;
            if let Some(arm) = wakeup_arm(self.now, DEADLINES[i], tick, self.shadow, own) {
                (self.compare, self.shadow) = (arm.at, arm.shadow);
            }
            self
        }

        /// `trap::dispatch_tick_arm`: the tick, a pending shadow, the floor.
        fn dispatch(mut self) -> Self {
            let mut tick = self.now + TICK;
            if self.shadow > self.now && self.shadow < tick {
                tick = self.shadow;
            }
            self.compare = dispatch_arm(self.now, tick, self.own());
            self.user = true;
            self
        }

        /// `idle::sleep` with `trap::idle_arm`.
        fn sleep(mut self) -> Self {
            let own = self.own();
            self.shadow = if own > self.now && own != u64::MAX { own } else { 0 };
            self.compare = sleep_arm(self.now, own, self.now + NET).at;
            self
        }

        /// `idle::on_timer`: the net, a pending shadow kept and honoured.
        fn loop_timer(mut self) -> Self {
            let net = self.now + NET;
            let pending = self.shadow > self.now && self.shadow < net;
            self.compare = if pending { self.shadow } else { net };
            self
        }

        /// The timer trap in user code: the delivery (`walked`: not skipped as busy) and
        /// `trap::rearm_own`.
        fn trap(mut self, walked: bool) -> Self {
            if walked {
                for (i, &d) in DEADLINES.iter().enumerate() {
                    if d <= self.now {
                        self.floor &= !(1 << i);
                    }
                }
            }
            let arm = rearm(self.now, self.now + TICK, self.own());
            (self.compare, self.shadow) = (arm.at, arm.shadow);
            self
        }

        /// The invariant where the hart leaves the kernel.
        fn leaves(self, what: &str) -> Self {
            let bound = self.own().max(self.now);
            assert!(
                self.compare <= bound,
                "{what}: timer {} past the floor {bound} (now {} shadow {} floor {:#b})",
                self.compare,
                self.now,
                self.shadow,
                self.floor
            );
            assert!(!self.user || self.compare <= self.now + TICK, "{what}: past the tick");
            self
        }
    }

    /// Every order of the events a hart's timer sees, to the end of the model's clock: block
    /// with a deadline, arm a cap, arm for a receive that finds its message, a deadline ended
    /// by another hart, the timer in the loop, a dispatch, a sleep, the timer trap in user code
    /// (delivering or skipped), a preemption, a clock step — the floor read exact or while a
    /// walk runs. Wherever user code runs next or the hart sleeps, its timer is at or before
    /// its own floor (now when that is due).
    #[test]
    fn test_reject_any_order_of_events_that_leaves_the_timer_past_the_own_floor() {
        let start = Hart { now: 0, compare: NET, shadow: 0, floor: 0, user: false };
        let mut seen = std::collections::BTreeSet::new();
        let mut open = std::vec![start];
        while let Some(h) = open.pop() {
            if !seen.insert(h) {
                continue;
            }
            let mut next = std::vec::Vec::new();
            for i in 0..DEADLINES.len() {
                if h.floor & (1 << i) != 0 {
                    next.push(Hart { floor: h.floor & !(1 << i), ..h });
                }
            }
            if h.now < END {
                next.push(Hart { now: h.now + 1, ..h });
            }
            if h.user {
                for i in 0..DEADLINES.len() {
                    for own in [h.own(), h.now] {
                        let armed = h.arm(i, own);
                        let held = Hart { floor: armed.floor | (1 << i), ..armed };
                        next.push(armed.leaves("a receive that found its message"));
                        next.push(held.leaves("a cap armed"));
                        next.push(Hart { user: false, ..held });
                    }
                }
                next.push(Hart { user: false, ..h });
                if h.compare <= h.now {
                    next.push(h.trap(true).leaves("a trap that delivered"));
                    next.push(h.trap(false).leaves("a trap whose walk was skipped"));
                }
            } else {
                next.push(h.dispatch().leaves("a dispatch"));
                next.push(h.sleep().leaves("a sleep"));
                if h.compare <= h.now {
                    next.push(h.loop_timer());
                }
            }
            open.extend(next);
        }
        assert!(seen.len() > 1_000, "the model explored {} states", seen.len());
    }

    /// On time, a periodic timer moves one period on; delivered late, it fires once, counts
    /// the periods that passed and is ahead of the clock again on its own phase.
    #[test]
    fn test_reject_a_periodic_timer_that_trails_its_deadline() {
        let interval = 5_000_000;
        assert_eq!(periodic_rearm(100_000, interval, 100_000), (100_000 + interval, 0));
        assert_eq!(
            periodic_rearm(100_000, interval, 100_000 + interval - 1),
            (100_000 + interval, 0)
        );
        let now = 100_000 + 6_000_000_000 + 1_234;
        let (next, missed) = periodic_rearm(100_000, interval, now);
        assert_eq!(missed, 1_200);
        assert!(next > now && next <= now + interval);
        assert_eq!((next - 100_000) % interval, 0, "the timer keeps its phase");
        assert_eq!(periodic_rearm(7, 0, u64::MAX), (7, 0), "a one-shot is not moved");
    }

    /// User code runs until its tick — or until this hart's own next deadline, when that
    /// comes first.
    #[test]
    fn a_dispatch_arms_the_tick_or_an_earlier_own_deadline() {
        let (now, tick) = (1_000, 101_000);
        assert_eq!(dispatch_arm(now, tick, u64::MAX), tick);
        assert_eq!(dispatch_arm(now, tick, 50_000), 50_000);
        assert_eq!(dispatch_arm(now, tick, tick + 1), tick);
    }

    /// A deadline already due is never pushed out by a dispatch: the timer fires as the user
    /// code runs, however often the hart switches tasks.
    #[test]
    fn test_reject_a_dispatch_that_pushes_a_due_deadline_out() {
        let tick = 100_000;
        for now in [1_000, 50_000, 99_999] {
            for own in [0, 1, now - 1, now] {
                assert_eq!(dispatch_arm(now, now + tick, own), now);
            }
        }
        // The busy hart of the finding: a switch every 10 us for 6 s, a 5 ms deadline at
        // 5 ms — every dispatch after it arms `now`.
        let own = 5_000;
        let mut now = 0;
        while now < 6_000_000 {
            let at = dispatch_arm(now, now + tick, own);
            assert!(at <= own.max(now));
            now += 10;
        }
    }

    /// A hart with an own deadline before its net sleeps until that deadline; with none (or one
    /// after the net) until the net.
    #[test]
    fn a_sleeping_hart_wakes_for_its_own_deadline_else_its_net() {
        let (now, net) = (1_000, 500_001_000);
        assert_eq!(sleep_arm(now, 9_000, net), SleepArm { at: 9_000, net: false });
        assert_eq!(sleep_arm(now, u64::MAX, net), SleepArm { at: net, net: true });
        assert_eq!(sleep_arm(now, net + 1, net), SleepArm { at: net, net: true });
    }

    /// Never later than a pending own deadline, and never in the future when a deadline (or
    /// the heartbeat) is already due: the timer written past it would drop its interrupt.
    #[test]
    fn test_reject_sleep_past_a_due_or_pending_deadline() {
        let net = 500_000_000;
        for own in [1, 2_000, 499_999_999] {
            assert!(sleep_arm(0, own, net).at <= own);
        }
        assert_eq!(sleep_arm(5_000, 5_000, net), SleepArm { at: 5_000, net: false });
        assert_eq!(sleep_arm(5_000, 4_000, net), SleepArm { at: 5_000, net: false });
        assert_eq!(sleep_arm(5_000, u64::MAX, 5_000), SleepArm { at: 5_000, net: false });
    }

    /// A timed wait is pending until its deadline and passed at it — whatever its kind.
    #[test]
    fn a_timed_wait_expires_at_its_deadline() {
        let d = Some(5_000_000);
        assert_eq!(deadline_verdict(d, 0, true), DeadlineVerdict::Pending(5_000_000));
        assert_eq!(deadline_verdict(d, 4_999_999, true), DeadlineVerdict::Pending(5_000_000));
        assert_eq!(deadline_verdict(d, 5_000_000, true), DeadlineVerdict::Expired);
        assert_eq!(deadline_verdict(d, u64::MAX, true), DeadlineVerdict::Expired);
    }

    /// A wait still being prepared is never taken out of it — its thread is not blocked yet —
    /// and its deadline bounds the gate even when it has passed: the next walk looks again.
    #[test]
    fn test_reject_a_preparing_wait_expires_or_leaves_the_gate() {
        let d = Some(5_000_000);
        for now in [0, 5_000_000, u64::MAX] {
            let verdict = deadline_verdict(d, now, false);
            assert_eq!(verdict, DeadlineVerdict::Pending(5_000_000));
            assert_eq!(verdict.pending(), Some(5_000_000));
        }
        assert_eq!(deadline_verdict(Some(0), u64::MAX, false), DeadlineVerdict::Untimed);
    }

    /// A deadline of 0 is "wait forever", and a kind without a clock (a call, a child, a
    /// page-in) is never timed out — not even at the end of time.
    #[test]
    fn test_reject_untimed_waits_never_expire() {
        assert_eq!(deadline_verdict(Some(0), u64::MAX, true), DeadlineVerdict::Untimed);
        assert_eq!(deadline_verdict(None, u64::MAX, true), DeadlineVerdict::Untimed);
    }

    /// The gate is the earliest PENDING deadline: what expired and what is untimed do not
    /// bound it, and with nothing pending it is open (`u64::MAX`).
    #[test]
    fn the_gate_is_the_earliest_pending_deadline() {
        let now = 1_000;
        let waits = [Some(9_000), Some(4_000), Some(500), Some(0), None];
        let verdicts = waits.map(|d| deadline_verdict(d, now, true));
        assert_eq!(verdicts.iter().filter_map(|v| v.pending()).min(), Some(4_000));
        assert_eq!(verdicts.iter().filter(|v| **v == DeadlineVerdict::Expired).count(), 1);
        let quiet = [Some(0), None].map(|d| deadline_verdict(d, now, true));
        assert_eq!(quiet.iter().filter_map(|v| v.pending()).min(), None);
    }
}
