// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Tests of `futex` (RFC-0124 §2–§3): the table's order and separation, the pure
//! rules of a wait, and the wait's two steps against a waker — the steps the syscall takes
//! (`syscall::api::futex`), on the real table and the real wait word, with a word of the model.
//! NOTE: Tests only; no kernel logic. Deterministic: every interleaving of one waiter and one
//! waker, and seeded interleavings of several.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

extern crate alloc;
use alloc::vec::Vec;

use super::*;
use crate::sync::wait_word::{Commit, Wait, Wake};

/// The model's threads: thread `id`'s node is `pool[id]`; 0 names nobody.
struct Pool(Vec<Node>);

impl Pool {
    fn of(threads: usize) -> Self {
        Self((0..=threads).map(|_| Node::new()).collect())
    }
}

impl Nodes for Pool {
    fn node(&self, id: u32) -> Option<&Node> {
        self.0.get(id as usize).filter(|_| id != 0)
    }
}

const WORD: Key = Key { space: 7, addr: 0x4000_1000 };

fn taken(table: &FutexTable, pool: &Pool, key: Key, max: usize) -> Vec<u32> {
    let mut out = [0u32; 8];
    let n = table.take(pool, key, &mut out[..max]);
    out[..n].to_vec()
}

#[test]
fn waiters_without_a_time_right_wake_in_the_order_they_came() {
    let (table, pool) = (FutexTable::new(), Pool::of(4));
    for id in [3, 1, 4, 2] {
        table.register(&pool, WORD, id, 0);
    }
    assert_eq!(taken(&table, &pool, WORD, 1), [3]);
    assert_eq!(taken(&table, &pool, WORD, 8), [1, 4, 2]);
    assert_eq!(taken(&table, &pool, WORD, 8), []);
}

#[test]
fn a_wake_takes_time_rights_first_earliest_deadline_first() {
    let (table, pool) = (FutexTable::new(), Pool::of(5));
    table.register(&pool, WORD, 1, 0);
    table.register(&pool, WORD, 2, 900);
    table.register(&pool, WORD, 3, 0);
    table.register(&pool, WORD, 4, 300);
    table.register(&pool, WORD, 5, 300);
    // 4 and 5 share a deadline: the one that came first. Then the later deadline, then the
    // waiters with no time right as they came.
    assert_eq!(taken(&table, &pool, WORD, 8), [4, 5, 2, 1, 3]);
}

#[test]
fn test_reject_wake_in_a_foreign_space() {
    let (table, pool) = (FutexTable::new(), Pool::of(3));
    let theirs = Key { space: WORD.space + 1, ..WORD };
    // The same address in another space, and a word of this space in the same bucket.
    let beside = (1..)
        .map(|n| Key { addr: WORD.addr + 4 * n, ..WORD })
        .find(|key| key.bucket() == WORD.bucket())
        .expect("a second word of the bucket");
    table.register(&pool, WORD, 1, 0);
    table.register(&pool, theirs, 2, 0);
    table.register(&pool, beside, 3, 0);

    assert_eq!(taken(&table, &pool, theirs, 8), [2], "a wake reaches its own space only");
    assert_eq!(taken(&table, &pool, theirs, 8), []);
    assert!(table.waits_on(&pool, WORD, 1) && table.waits_on(&pool, beside, 3));
    assert!(!table.waits_on(&pool, theirs, 1), "a waiter is found by its own key only");
    assert_eq!(taken(&table, &pool, beside, 8), [3]);
    assert_eq!(taken(&table, &pool, WORD, 8), [1]);
}

#[test]
fn a_wake_leaves_its_mark_and_the_thread_takes_it_once() {
    let (table, pool) = (FutexTable::new(), Pool::of(1));
    assert!(!pool.0[1].take_woken(), "nothing woke a thread that never waited");
    table.register(&pool, WORD, 1, 0);
    assert!(!pool.0[1].take_woken(), "a waiting thread is not woken");
    assert_eq!(taken(&table, &pool, WORD, 8), [1]);
    assert!(pool.0[1].take_woken());
    assert!(!pool.0[1].take_woken(), "the mark is taken once");
}

#[test]
fn unlink_ends_a_wait_and_keeps_the_mark_of_a_wake() {
    let (table, pool) = (FutexTable::new(), Pool::of(3));
    for id in [1, 2, 3] {
        table.register(&pool, WORD, id, 0);
    }
    assert!(table.unlink(&pool, 2), "from the middle of the list");
    assert!(!table.unlink(&pool, 2), "it waits no more");
    assert!(!table.waits_on(&pool, WORD, 2));
    assert_eq!(taken(&table, &pool, WORD, 1), [1]);
    // The wake counted thread 1: its way out of the wait finds nothing to unlink, the mark stays.
    assert!(!table.unlink(&pool, 1));
    assert!(pool.0[1].take_woken());
    assert!(table.unlink(&pool, 3), "the last of the list");
    assert_eq!(taken(&table, &pool, WORD, 8), []);
}

#[test]
fn a_thread_that_waits_again_leaves_its_first_word() {
    let (table, pool) = (FutexTable::new(), Pool::of(2));
    let other = Key { addr: WORD.addr + 0x40, ..WORD };
    table.register(&pool, WORD, 1, 0);
    table.register(&pool, WORD, 2, 0);
    table.register(&pool, other, 1, 0);
    assert_eq!(taken(&table, &pool, WORD, 8), [2], "a thread waits on one word");
    assert_eq!(taken(&table, &pool, other, 8), [1]);
}

#[test]
fn a_waker_finds_its_lender_while_it_still_waits_on_the_word() {
    // R3's question: a waker that borrows from thread 2 gives back while 2 waits on the word.
    let (table, pool) = (FutexTable::new(), Pool::of(2));
    table.register(&pool, WORD, 1, 100);
    table.register(&pool, WORD, 2, 200);
    assert_eq!(taken(&table, &pool, WORD, 1), [1], "the earlier deadline is woken, not the lender");
    assert!(table.waits_on(&pool, WORD, 2));
    assert_eq!(taken(&table, &pool, WORD, 1), [2]);
    assert!(!table.waits_on(&pool, WORD, 2), "a woken lender takes its right back by its wake");
}

#[test]
fn test_reject_futex_owner_outside_the_process() {
    const WAITERS: u32 = 1 << 31;
    let never = |_: u32| false;
    let always = |_: u32| true;
    assert_eq!(owner_of(9 | WAITERS, 4, always), Ok(9), "the bits above the id are the lock's");
    assert_eq!(owner_of(9, 4, never), Err(Refused::OwnerGone), "no live thread of the process");
    assert_eq!(owner_of(0, 4, always), Err(Refused::OwnerGone), "a lock nobody holds");
    assert_eq!(owner_of(WAITERS, 4, always), Err(Refused::OwnerGone));
    assert_eq!(owner_of(4, 4, always), Err(Refused::OwnerGone), "nobody lends to itself");
    // The question is asked about the id the word names and nothing else.
    assert_eq!(owner_of(9 | WAITERS, 4, |id| id == 9), Ok(9));
}

#[test]
fn test_reject_futex_on_a_word_that_is_no_user_word() {
    const LIMIT: usize = 0x40_0000_0000;
    assert_eq!(word_addr(0x1000, LIMIT), Ok(0x1000));
    assert_eq!(word_addr(LIMIT - 4, LIMIT), Ok(LIMIT - 4));
    assert_eq!(word_addr(0, LIMIT), Err(Refused::Address));
    assert_eq!(word_addr(0x1002, LIMIT), Err(Refused::Address), "unaligned");
    assert_eq!(word_addr(LIMIT, LIMIT), Err(Refused::Address), "past user memory");
    assert_eq!(word_addr(LIMIT - 2, LIMIT), Err(Refused::Address));
    assert_eq!(word_addr(usize::MAX - 3, LIMIT), Err(Refused::Address), "no wrap");
}

#[test]
fn test_reject_futex_wait_with_an_unknown_flag() {
    assert_eq!(owner_flag(0), Ok(false));
    assert_eq!(owner_flag(FLAG_OWNER), Ok(true));
    assert_eq!(owner_flag(2), Err(Refused::Flags));
    assert_eq!(owner_flag(FLAG_OWNER | 4), Err(Refused::Flags));
}

// ——— the wait's two steps against a waker ———

const EXPECTED: u32 = 1;
const CHANGED: u32 = 2;

/// How a waiter's call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// It read a word that is not the expected one.
    Changed,
    /// A wake ended its wait.
    Woken,
}

/// Where a waiter's call is: the steps of `syscall::api::futex::wait`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// The call's entry, also its re-execution after a wake.
    Enter,
    Prepare,
    Register,
    Read,
    Commit,
    /// Blocked: off its hart until a wake makes it runnable.
    Parked,
    Done(End),
}

struct Waiter {
    id: u32,
    at: At,
    wait: Wait,
}

/// A waker: it changes the word, then takes waiters and wakes them until none is left.
struct Waker {
    stored: bool,
    woke: Vec<u32>,
    done: bool,
}

struct World {
    table: FutexTable,
    pool: Pool,
    word: u32,
    waiters: Vec<Waiter>,
    wakers: Vec<Waker>,
}

impl World {
    fn new(waiters: usize, wakers: usize) -> Self {
        Self {
            table: FutexTable::new(),
            pool: Pool::of(waiters),
            word: EXPECTED,
            waiters: (1..=waiters as u32)
                .map(|id| Waiter { id, at: At::Enter, wait: Wait::Running })
                .collect(),
            wakers: (0..wakers)
                .map(|_| Waker { stored: false, woke: Vec::new(), done: false })
                .collect(),
        }
    }

    /// The actors that can take a step: waiters first, then wakers.
    fn ready(&self) -> Vec<usize> {
        let waiters = self.waiters.iter().map(|w| !matches!(w.at, At::Parked | At::Done(_)));
        let wakers = self.wakers.iter().map(|w| !w.done);
        waiters.chain(wakers).enumerate().filter_map(|(i, ready)| ready.then_some(i)).collect()
    }

    fn step(&mut self, actor: usize) {
        match actor.checked_sub(self.waiters.len()) {
            None => self.step_waiter(actor),
            Some(waker) => self.step_waker(waker),
        }
    }

    fn step_waiter(&mut self, i: usize) {
        let (table, pool, word) = (&self.table, &self.pool, self.word);
        let w = &mut self.waiters[i];
        // Every way out of the wait: the registration is taken back, and a wake that came
        // first is the answer.
        let leave = |or: Option<End>| {
            let _ = table.unlink(pool, w.id);
            if pool.0[w.id as usize].take_woken() {
                Some(End::Woken)
            } else {
                or
            }
        };
        w.at = match w.at {
            At::Enter => leave(None).map_or(At::Prepare, At::Done),
            At::Prepare => {
                w.wait = w.wait.prepare();
                At::Register
            }
            At::Register => {
                table.register(pool, WORD, w.id, 0);
                At::Read
            }
            At::Read if word != EXPECTED => {
                w.wait = Wait::Running;
                At::Done(leave(Some(End::Changed)).unwrap_or(End::Changed))
            }
            At::Read => At::Commit,
            At::Commit => {
                let (wait, commit) = w.wait.commit();
                w.wait = wait;
                match commit {
                    Commit::Blocked => At::Parked,
                    Commit::Woken => At::Enter,
                }
            }
            at @ (At::Parked | At::Done(_)) => at,
        };
    }

    fn step_waker(&mut self, k: usize) {
        let waker = &mut self.wakers[k];
        if !waker.stored {
            self.word = CHANGED;
            waker.stored = true;
        } else if let Some(id) = waker.woke.pop() {
            let w = &mut self.waiters[id as usize - 1];
            let (wait, verdict) = w.wait.wake();
            w.wait = wait;
            if verdict == Wake::Run {
                assert_eq!(w.at, At::Parked);
                w.at = At::Enter;
            }
        } else {
            let mut out = [0u32; 2];
            let n = self.table.take(&self.pool, WORD, &mut out);
            waker.woke.extend_from_slice(&out[..n]);
            waker.done = n == 0;
        }
    }

    /// Runs until nobody can step; `choose(n)` picks one of `n` ready actors. The number of
    /// ready actors at every step.
    fn run(&mut self, mut choose: impl FnMut(usize, usize) -> usize) -> Vec<usize> {
        let mut widths = Vec::new();
        loop {
            let ready = self.ready();
            if ready.is_empty() {
                return widths;
            }
            assert!(widths.len() < 10_000, "the model does not end");
            let pick = choose(widths.len(), ready.len());
            widths.push(ready.len());
            self.step(ready[pick]);
        }
    }

    /// The property: every waker changed the word and woke whom it found — so no waiter is left
    /// blocked, each call ended by the changed word or by a wake, and nothing is left behind.
    fn assert_no_wake_lost(&self, what: &dyn core::fmt::Debug) {
        for w in &self.waiters {
            assert!(matches!(w.at, At::Done(_)), "thread {} is left at {:?}: {what:?}", w.id, w.at);
            assert!(!self.table.waits_on(&self.pool, WORD, w.id), "{what:?}");
            assert!(!self.pool.0[w.id as usize].take_woken(), "a mark outlived its call: {what:?}");
        }
        assert_eq!(taken(&self.table, &self.pool, WORD, 8), [], "{what:?}");
    }
}

#[test]
fn no_interleaving_of_a_waiter_and_a_waker_loses_the_wake() {
    // Every schedule: a script of choices, advanced like an odometer over the widths it met.
    let mut script: Vec<usize> = Vec::new();
    let mut schedules = 0;
    loop {
        let mut world = World::new(1, 1);
        let widths = world.run(|step, _| script.get(step).copied().unwrap_or(0));
        world.assert_no_wake_lost(&script);
        schedules += 1;
        script.resize(widths.len(), 0);
        let Some(last) = (0..widths.len()).rev().find(|&i| script[i] + 1 < widths[i]) else {
            break;
        };
        script[last] += 1;
        script.truncate(last + 1);
    }
    assert!(schedules >= 15, "every interleaving of the two ran: {schedules}");
}

#[test]
fn no_wake_is_lost_over_seeded_interleavings_of_several_waiters_and_wakers() {
    for seed in 1..=4000u64 {
        // xorshift64*: the schedule's only source of choice.
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_f491_4f6c_dd1d)
        };
        let mut world = World::new(5, 2);
        let _ = world.run(|_, ready| (next() >> 33) as usize % ready);
        world.assert_no_wake_lost(&seed);
    }
}
