// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a lower bound of pending deadlines kept by two parties under no common lock
//! (TASK-0330 P4): a waiter lowers it as it starts to wait, a walk over every waiter sets it
//! exact. Before, the walk stored its result over the one word both wrote: a waiter that
//! started between the walk's look at it and that store was in no bound, and its deadline was
//! delivered by the next walk for another waiter's. The bound is two words now — `noted`,
//! lowered by waiters and cleared when a walk begins, and `walked`, the last walk's result —
//! read as their minimum under the walks' sequence: a read that overlaps a walk is made again
//! after it. The sequence also makes the walks serial: a walk begins by turning it from even to
//! odd in one step ([`Walks::try_begin`]), so a hart that finds one running walks nothing — it
//! is no lock, nobody waits to walk.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `tests` below (host): every interleaving of a waiter that waits, leaves and
//!   waits again beside two walks and a reader, with the timed-waiters index; two walkers at
//!   once (one walks, the other skips); a skipper's due waiter seen by the walk that runs; the
//!   orders that would lose one (the index read before the clear, the gate or the walk's clock
//!   misplaced); a reader that holds a ranked lock; a failed begin that moves the word; two
//!   threads racing begins, 10^5 rounds
//! INVARIANTS: walks are serial (the type's: one [`Walk`] at a time, ended by its drop); a
//!   waiter lowers inside the hold of the lock a walk's look at it takes, the hold that makes
//!   its wait visible; a walk counts every waiter it sees, preparing or blocked; a reader holds
//!   no ranked lock (asserted: a walk takes them).
//!   Then a read never returns more than the deadline of a waiter that lowered before the read
//!   began and still waits: its note is cleared only by a walk that began after it lowered —
//!   which therefore saw it — and that walk's result is the first a stable read can return.
//!   A walk that sees its waiters through an index (`sched::record`'s timed waiters) reads the
//!   index after its clear: a waiter sets its bit before it lowers, so a waiter that lowered
//!   before the clear is in what the walk reads, one that lowers after it is kept in `noted`.
//! ADR: docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md

use core::sync::atomic::{AtomicU64, Ordering};

/// The sequence of the walks over one kind of waiter: odd while one runs.
pub struct Walks(AtomicU64);

impl Walks {
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// A walk begins, unless one runs: the sequence goes from even to odd in one AMO (a CAS is an
    /// LR/SC loop without Zacas — other harts on the line starved it, board cycle 5), and reads
    /// wait until the guard drops. Before the first [`Bound::clear`]. `None`: a walk runs, which
    /// began after a caller's kept [`Self::stable`] read; the OR changed no bit, built no guard.
    #[must_use = "the walk ends when its guard drops"]
    pub fn try_begin(&self) -> Option<Walk<'_>> {
        if self.0.fetch_or(1, Ordering::SeqCst) & 1 != 0 {
            return None;
        }
        Some(Walk(self))
    }

    /// What `read` returns with no walk running beside it: a read that overlaps one is made
    /// again after it. The reader holds no ranked lock (asserted where the rank check is built):
    /// a walk takes thread, object and queue locks, so it ends; the reader waits as it would for
    /// the walk's lock, and gets a value it can keep — a placeholder ("due now") read by a hart
    /// about to sleep became its armed deadline's shadow, and the deadline it had armed was
    /// delivered at its next tick. Never called inside a walk on the walking hart (it would wait
    /// for itself): a walk masks its hart's interrupts.
    pub fn stable(&self, read: impl Fn() -> u64) -> u64 {
        assert!(super::ranked::holds_none(), "ranked lock held by a bound's reader");
        loop {
            if let Some(seen) = self.open() {
                let value = read();
                if self.kept(seen) {
                    return value;
                }
            }
            core::hint::spin_loop();
        }
    }

    /// What `read` returns with no walk beside it, without waiting: `None` while one runs or
    /// when one began during the read. For a reader that may hold a lock a walk takes, or run
    /// inside a walk on the walking hart (a dispatch's timer arm under a thread hold,
    /// `trap::dispatch_tick_arm`): it takes `None` for "due now" — one early interrupt, never a
    /// late one, and never a wait.
    pub fn peek(&self, read: impl Fn() -> u64) -> Option<u64> {
        let seen = self.open()?;
        let value = read();
        self.kept(seen).then_some(value)
    }

    /// A read begins: the sequence, `None` inside a walk.
    fn open(&self) -> Option<u64> {
        let seen = self.0.load(Ordering::SeqCst);
        (seen & 1 == 0).then_some(seen)
    }

    /// Whether no walk began since [`Self::open`] returned `seen`.
    fn kept(&self, seen: u64) -> bool {
        self.0.load(Ordering::SeqCst) == seen
    }
}

/// A walk that runs ([`Walks::try_begin`]): the sequence is odd until the guard drops, after
/// the last [`Bound::publish`].
#[must_use = "dropping the guard ends the walk"]
pub struct Walk<'a>(&'a Walks);

impl Drop for Walk<'_> {
    fn drop(&mut self) {
        self.0 .0.fetch_add(1, Ordering::SeqCst);
    }
}

/// One bound: of a hart, or of all.
pub struct Bound {
    noted: AtomicU64,
    walked: AtomicU64,
    scratch: AtomicU64,
}

impl Bound {
    pub const fn new() -> Self {
        Self {
            noted: AtomicU64::new(u64::MAX),
            walked: AtomicU64::new(u64::MAX),
            scratch: AtomicU64::new(u64::MAX),
        }
    }

    /// A waiter's deadline `ns`, as it starts to wait (the module's invariant names the hold).
    pub fn lower(&self, ns: u64) {
        self.noted.fetch_min(ns, Ordering::SeqCst);
    }

    /// A walk begins ([`Walks::try_begin`] first): what waiters note from here on is kept.
    pub fn clear(&self) {
        self.scratch.store(u64::MAX, Ordering::SeqCst);
        self.noted.store(u64::MAX, Ordering::SeqCst);
    }

    /// The walk saw a waiter with deadline `ns` still pending.
    pub fn note(&self, ns: u64) {
        self.scratch.fetch_min(ns, Ordering::SeqCst);
    }

    /// The walk's result becomes the bound (its [`Walk`] dropped after).
    pub fn publish(&self) {
        self.walked.store(self.scratch.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// The bound, inside [`Walks::stable`] (`u64::MAX`: no deadline pending).
    pub fn get(&self) -> u64 {
        self.noted.load(Ordering::SeqCst).min(self.walked.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::{Bound, Walk, Walks};
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU64, Ordering};

    const DEADLINE: u64 = 700;
    /// The waiter's bit in the model's index word.
    const BIT: u64 = 1;

    /// One step of a party; a party's steps run in order, the parties in any order. `usize`:
    /// which walker.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Step {
        /// The waiter's hold: its wait becomes visible, its index bit is set, it lowers the bound.
        Wait,
        /// The waiter's wait ends (a wake, an abort); its bit stays.
        Leave,
        /// The walker reads the clock — the model's time is the step's position.
        Clock(usize),
        /// The walker reads its gate through `stable`, cut to one step: a read that meets a
        /// running walk is the same read after it, so an order where it meets one is dropped.
        Gate(usize),
        Begin(usize),
        Clear(usize),
        /// The walker reads the index.
        Bits(usize),
        /// The walker's look at the waiter under its lock, if it read the waiter's bit: a wait
        /// is noted, no wait clears the bit (inside that hold).
        Look(usize),
        Publish(usize),
        End(usize),
        ReadSeq,
        ReadBound,
        ReadCheck,
    }

    use Step::*;

    /// A walk as `trap::own_deadlines` and the deadline walk run it.
    const WALK: [Step; 6] = [Begin(0), Clear(0), Bits(0), Look(0), Publish(0), End(0)];
    const READER: [Step; 3] = [ReadSeq, ReadBound, ReadCheck];

    fn walker(w: usize, steps: &[Step]) -> Vec<Step> {
        steps
            .iter()
            .map(|&s| match s {
                Clock(_) => Clock(w),
                Gate(_) => Gate(w),
                Begin(_) => Begin(w),
                Clear(_) => Clear(w),
                Bits(_) => Bits(w),
                Look(_) => Look(w),
                Publish(_) => Publish(w),
                End(_) => End(w),
                other => other,
            })
            .collect()
    }

    #[derive(Default)]
    struct Walker<'a> {
        walk: Option<Walk<'a>>,
        /// Its last `try_begin` found a walk running: it walks nothing.
        skipped: bool,
        bits: u64,
        /// The positions it read the clock at, in order.
        clocks: Vec<usize>,
        gate_at: usize,
        began_at: usize,
        /// Its look found the waiter waiting.
        saw: bool,
    }

    struct World<'a> {
        walks: &'a Walks,
        bound: Bound,
        index: AtomicU64,
        waiting: bool,
        walkers: [Walker<'a>; 2],
        waited_at: Option<usize>,
        read: Option<u64>,
        seq_seen: Option<u64>,
        value_seen: u64,
        /// The waiter waited at the read's start and has not left since.
        read_covered: bool,
    }

    impl<'a> World<'a> {
        fn new(walks: &'a Walks) -> Self {
            Self {
                walks,
                bound: Bound::new(),
                index: AtomicU64::new(0),
                waiting: false,
                walkers: [Walker::default(), Walker::default()],
                waited_at: None,
                read: None,
                seq_seen: None,
                value_seen: 0,
                read_covered: false,
            }
        }

        /// Runs `order`; `false`: a gate met a running walk (the order is another's).
        fn play(&mut self, order: &[Step]) -> bool {
            order.iter().enumerate().all(|(at, &step)| self.run(at, step))
        }

        fn run(&mut self, at: usize, step: Step) -> bool {
            let walks = self.walks;
            match step {
                Wait => {
                    self.waiting = true;
                    self.waited_at = Some(at);
                    self.index.fetch_or(BIT, Ordering::SeqCst);
                    self.bound.lower(DEADLINE);
                }
                Leave => {
                    self.waiting = false;
                    self.read_covered = false;
                }
                Clock(w) => self.walkers[w].clocks.push(at),
                Gate(w) => {
                    if walks.open().is_none() {
                        return false;
                    }
                    self.walkers[w].gate_at = at;
                }
                Begin(w) => {
                    let walk = walks.try_begin();
                    // Serial by type: a walk begins only while no other runs.
                    assert!(walk.is_none() || self.walkers[1 - w].walk.is_none());
                    let me = &mut self.walkers[w];
                    me.skipped = walk.is_none();
                    me.walk = walk;
                    me.began_at = at;
                }
                Clear(w) if self.walkers[w].walk.is_some() => self.bound.clear(),
                Bits(w) if self.walkers[w].walk.is_some() => {
                    self.walkers[w].bits = self.index.load(Ordering::SeqCst);
                }
                Look(w) if self.walkers[w].walk.is_some() && self.walkers[w].bits & BIT != 0 => {
                    if self.waiting {
                        self.bound.note(DEADLINE);
                        self.walkers[w].saw = true;
                    } else {
                        self.index.fetch_and(!BIT, Ordering::SeqCst);
                    }
                }
                Publish(w) if self.walkers[w].walk.is_some() => self.bound.publish(),
                End(w) => self.walkers[w].walk = None,
                // A skipped walker's steps do nothing.
                Clear(_) | Bits(_) | Look(_) | Publish(_) => {}
                // The reader is `Walks::stable` cut at its three loads.
                ReadSeq => {
                    self.seq_seen = walks.open();
                    self.read_covered = self.waiting;
                }
                ReadBound => self.value_seen = self.bound.get(),
                // A read beside a walk has no result: the reader makes it again.
                ReadCheck => {
                    let kept = self.seq_seen.is_some_and(|seen| walks.kept(seen));
                    self.read = kept.then_some(self.value_seen);
                }
            }
            true
        }
    }

    /// Every order of the parties' steps (each party's own order kept), handed to `f`.
    fn each(parties: &[&[Step]], f: &mut impl FnMut(&[Step])) {
        fn go(
            parties: &[&[Step]],
            prefix: &mut Vec<Step>,
            at: &mut [usize],
            f: &mut impl FnMut(&[Step]),
        ) {
            let mut done = true;
            for p in 0..parties.len() {
                if at[p] < parties[p].len() {
                    done = false;
                    prefix.push(parties[p][at[p]]);
                    at[p] += 1;
                    go(parties, prefix, at, f);
                    at[p] -= 1;
                    prefix.pop();
                }
            }
            if done {
                f(prefix);
            }
        }
        go(parties, &mut Vec::new(), &mut alloc::vec![0; parties.len()], f);
    }

    /// A waiter waits, leaves and waits again beside two walks that see it through the index; a
    /// reader reads beside all of it. A read while the waiter waits is never above its deadline —
    /// whichever walk looked before it waited, cleared its bit while it had left, cleared its
    /// note, or published over it.
    #[test]
    fn a_read_after_a_waiter_lowered_is_never_above_its_deadline() {
        let two_walks: Vec<Step> = WALK.iter().chain(WALK.iter()).copied().collect();
        let (mut orders, mut results) = (0, 0);
        each(&[&[Wait, Leave, Wait], &two_walks, &READER], &mut |order| {
            let walks = Walks::new();
            let mut world = World::new(&walks);
            assert!(world.play(order));
            orders += 1;
            if let Some(read) = world.read.filter(|_| world.read_covered) {
                assert!(read <= DEADLINE, "{order:?} read {read}");
                results += 1;
            }
        });
        assert!(orders > 300_000, "{orders}");
        // A result needs the read between two walks' bounds and inside a wait: before the walks,
        // between them and after, beside either wait.
        assert!(results >= 500, "{results}");
    }

    /// The index is read before the clear: a waiter that sets its bit and lowers between the two
    /// is neither read nor kept, and the walk publishes over it. Read after the clear, the same
    /// waiter is seen.
    #[test]
    fn test_reject_a_bit_read_before_the_clear_loses_a_waiter() {
        let walks = Walks::new();
        let mut lost = World::new(&walks);
        assert!(lost.play(&[Begin(0), Bits(0), Wait, Clear(0), Look(0), Publish(0), End(0)]));
        assert!(lost.waiting);
        assert!(walks.stable(|| lost.bound.get()) > DEADLINE);
        let walks = Walks::new();
        let mut kept = World::new(&walks);
        assert!(kept.play(&[Begin(0), Clear(0), Wait, Bits(0), Look(0), Publish(0), End(0)]));
        assert_eq!(walks.stable(|| kept.bound.get()), DEADLINE);
    }

    /// Two walkers at once: in every order one walks and a walker that meets it walks nothing,
    /// and the waiter beside them is in the bound afterwards.
    /// A read that may not wait (a dispatch's arm under a thread hold) gets the value with no
    /// walk beside it and `None` while one runs — never a wait, never a value read mid-walk.
    #[test]
    fn test_reject_a_peek_that_waits_or_reads_inside_a_walk() {
        let walks = Walks::new();
        assert_eq!(walks.peek(|| 42), Some(42));
        let walk = walks.try_begin();
        assert!(walk.is_some());
        assert_eq!(walks.peek(|| 42), None);
        drop(walk);
        assert_eq!(walks.peek(|| 43), Some(43));
    }

    #[test]
    fn test_reject_two_walks_at_once() {
        let walks = Walks::new();
        let first = walks.try_begin();
        assert!(first.is_some());
        assert!(walks.try_begin().is_none());
        assert_eq!(walks.open(), None);
        drop(first);
        assert!(walks.try_begin().is_some());
        assert!(walks.open().is_some(), "the guard's drop ended the walk");

        let (w0, w1) = (walker(0, &WALK), walker(1, &WALK));
        let (mut orders, mut skips) = (0, 0);
        each(&[&[Wait], &w0, &w1], &mut |order| {
            let walks = Walks::new();
            let mut world = World::new(&walks);
            assert!(world.play(order));
            orders += 1;
            skips += world.walkers.iter().filter(|w| w.skipped).count();
            assert_eq!(walks.stable(|| world.bound.get()), DEADLINE, "{order:?}");
        });
        assert_eq!(orders, 12_012);
        assert!(skips > 0 && skips < orders);
    }

    /// A begin that meets a running walk changes no bit (a guard built and dropped on that path
    /// would end the running walk); a begin moves even to odd, the end odd to even, once each.
    #[test]
    fn test_reject_a_failed_begin_that_moves_the_sequence() {
        let walks = Walks::new();
        let first = walks.try_begin();
        assert!(first.is_some() && walks.0.load(Ordering::SeqCst) == 1);
        assert!(walks.try_begin().is_none() && walks.try_begin().is_none());
        assert_eq!(walks.0.load(Ordering::SeqCst), 1, "a failed begin moved the word");
        drop(first);
        assert_eq!(walks.0.load(Ordering::SeqCst), 2, "the end moved odd to even once");
        let second = walks.try_begin();
        assert!(second.is_some() && walks.0.load(Ordering::SeqCst) == 3, "even to odd by one");
    }

    /// Two threads begin at once, 10^5 rounds, each holding its guard until both tried: exactly
    /// one walks a round, and the sequence counts two moves a round — no more, no fewer.
    #[test]
    fn two_racing_begins_make_exactly_one_walk() {
        use std::sync::atomic::AtomicUsize;
        const ROUNDS: usize = 100_000;
        let (walks, arrived, walked) = (Walks::new(), AtomicUsize::new(0), AtomicUsize::new(0));
        let meet = |n: usize| {
            arrived.fetch_add(1, Ordering::SeqCst);
            while arrived.load(Ordering::SeqCst) < 2 * n {
                std::thread::yield_now();
            }
        };
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| {
                    for round in 0..ROUNDS {
                        meet(2 * round + 1);
                        let walk = walks.try_begin();
                        walked.fetch_add(usize::from(walk.is_some()), Ordering::SeqCst);
                        meet(2 * round + 2);
                        assert_eq!(walked.load(Ordering::SeqCst), round + 1, "round {round}");
                        drop(walk);
                    }
                });
            }
        });
        assert_eq!(walks.0.load(Ordering::SeqCst), 2 * ROUNDS as u64);
    }

    /// The deadline walk's caller: the clock, the gate through `stable`, `try_begin`, the clock
    /// again (the walk's `now`), then the walk.
    const CALLER: [Step; 8] =
        [Clock(0), Gate(0), Begin(0), Clock(0), Clear(0), Bits(0), Look(0), End(0)];

    /// A walker that skips leaves what was due to it to the walk that runs: that walk began after
    /// the skipper's gate, its clock is later than the skipper's, and it saw every waiter that
    /// waited before the skipper read the clock.
    #[test]
    fn a_walker_that_skips_is_covered_by_the_walk_that_runs() {
        let (a, b) = (walker(0, &CALLER), walker(1, &CALLER));
        let mut skips = 0;
        each(&[&[Wait], &a, &b], &mut |order| {
            let walks = Walks::new();
            let mut world = World::new(&walks);
            if !world.play(order) {
                return;
            }
            for (me, other) in [(0, 1), (1, 0)] {
                let (me, other) = (&world.walkers[me], &world.walkers[other]);
                if !me.skipped {
                    continue;
                }
                skips += 1;
                assert!(other.began_at > me.gate_at, "{order:?}");
                assert!(other.clocks[1] > me.clocks[0], "{order:?}");
                if world.waited_at.is_some_and(|w| w < me.clocks[0]) {
                    assert!(other.saw, "{order:?}");
                }
            }
        });
        assert!(skips > 1_000, "{skips}");
    }

    /// Without the stable gate in front of `try_begin`, a walk that began before the skipper and
    /// had looked already is skipped over: the waiter that waited before the skipper's clock is
    /// seen by no walk (it is in `noted`, for the next one).
    #[test]
    fn test_reject_a_skip_without_the_stable_gate_leaves_a_due_waiter_unseen() {
        let no_gate = [Clock(0), Begin(0), Clock(0), Clear(0), Bits(0), Look(0), End(0)];
        let (a, b) = (walker(0, &no_gate), walker(1, &no_gate));
        let mut unseen = 0;
        each(&[&[Wait], &a, &b], &mut |order| {
            let walks = Walks::new();
            let mut world = World::new(&walks);
            assert!(world.play(order));
            for (me, other) in [(0, 1), (1, 0)] {
                let (me, other) = (&world.walkers[me], &world.walkers[other]);
                let due = world.waited_at.is_some_and(|w| w < me.clocks[0]);
                unseen += usize::from(me.skipped && due && !other.saw);
            }
        });
        assert!(unseen > 0);
    }

    /// A walk whose `now` is the clock read before its begin can be behind the skipper's: a
    /// deadline between the two was due to the skipper and is not expired by the walk.
    #[test]
    fn test_reject_a_walk_clock_read_before_its_begin_is_behind_a_skipper() {
        let early_clock = [Clock(0), Gate(0), Begin(0), Clear(0), Bits(0), Look(0), End(0)];
        let (a, b) = (walker(0, &early_clock), walker(1, &early_clock));
        let mut behind = 0;
        each(&[&a, &b], &mut |order| {
            let walks = Walks::new();
            let mut world = World::new(&walks);
            if !world.play(order) {
                return;
            }
            for (me, other) in [(0, 1), (1, 0)] {
                let (me, other) = (&world.walkers[me], &world.walkers[other]);
                behind += usize::from(me.skipped && other.clocks[0] < me.clocks[0]);
            }
        });
        assert!(behind > 0);
    }

    /// The old shape — one word, the walk's result stored over it — loses the waiter that
    /// starts inside a walk; the two-word bound keeps it in the same order.
    #[test]
    fn test_reject_one_word_bound_loses_a_waiter_that_starts_inside_a_walk() {
        let word = AtomicU64::new(u64::MAX);
        // The walk looked (nobody waits), the waiter lowers, the walk stores its result.
        let looked = u64::MAX;
        word.fetch_min(DEADLINE, Ordering::SeqCst);
        word.store(looked, Ordering::SeqCst);
        assert!(word.load(Ordering::SeqCst) > DEADLINE);
        let (walks, bound) = (Walks::new(), Bound::new());
        let walk = walks.try_begin();
        bound.clear();
        bound.lower(DEADLINE);
        bound.publish();
        drop(walk);
        assert_eq!(walks.stable(|| bound.get()), DEADLINE);
    }

    /// A read inside a walk has no result, and one a walk began or ended over is not kept;
    /// after the walk it is exact — a bound nobody waits on is none.
    #[test]
    fn test_reject_a_read_beside_a_walk_and_a_walk_with_no_waiter_clears_the_bound() {
        let (walks, bound) = (Walks::new(), Bound::new());
        bound.lower(DEADLINE);
        assert_eq!(walks.stable(|| bound.get()), DEADLINE);
        let before = walks.open().unwrap();
        let walk = walks.try_begin();
        bound.clear();
        assert_eq!(walks.open(), None);
        assert!(!walks.kept(before));
        bound.publish();
        drop(walk);
        assert!(!walks.kept(before));
        assert_eq!(walks.stable(|| bound.get()), u64::MAX);
    }

    /// A reader holding a ranked lock could wait for a walk that waits for that lock: the read
    /// refuses where the rank check is built.
    #[cfg(any(debug_assertions, feature = "lock_rank_check"))]
    #[test]
    #[should_panic(expected = "ranked lock held by a bound's reader")]
    fn test_reject_a_reader_that_holds_a_ranked_lock() {
        use crate::sync::{lock_rank::Class, ranked::RankedLock};
        let thread = RankedLock::new(Class::Thread, ());
        let _held = thread.lock();
        let _ = Walks::new().stable(|| 0);
    }
}
