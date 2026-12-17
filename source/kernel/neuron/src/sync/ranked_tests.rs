// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host tests of the ranked lock (TASK-0330 P2, P11) — a hold excludes and its guard
//! releases, every take keeps its site, threads count without a lost update, the waiters take
//! in the order they arrived, a try and a bounded take never join the line, the ticket past
//! its wrap, and the rank refusals reaching a panic. A thread is a hart; the line of a lock is
//! read from its two words: the tickets drawn less the ticket served.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use super::*;

use std::time::{Duration, Instant};

/// The lock's line: its holder and the takers waiting behind it.
fn queued<T>(lock: &RankedLock<T>) -> usize {
    lock.next.load(Ordering::Acquire).wrapping_sub(lock.serving.load(Ordering::Acquire))
}

/// Waits until `seen` holds; a wait that does not end fails the test.
fn until(what: &str, seen: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !seen() {
        assert!(Instant::now() < end, "never seen: {what}");
        std::thread::yield_now();
    }
}

#[test]
fn a_hold_excludes_and_the_guard_releases() {
    let lock = RankedLock::new(Class::Ipc, 7usize);
    {
        let mut guard = lock.lock();
        *guard += 1;
        assert!(!lock.take_if_free(), "held");
        assert_eq!(queued(&lock), 1, "held by one, and the miss drew no ticket");
        assert!(!holds_none());
    }
    assert!(holds_none());
    assert_eq!(queued(&lock), 0, "free");
    assert_eq!(*lock.lock(), 8);
    assert_eq!(*lock.try_lock().expect("free"), 8);
}

#[test]
fn every_take_keeps_its_callers_line_as_the_site() {
    let lock = RankedLock::new(Class::Leaf, ());
    let here = |site: &Location<'_>, line: u32| {
        assert_eq!((site.file(), site.line()), (file!(), line));
    };
    here(lock.lock().site, line!());
    here(lock.try_lock().expect("free").site, line!());
    here(lock.lock_within(1).expect("free").site, line!());
}

#[test]
fn harts_count_together_without_a_lost_update() {
    use std::sync::Arc;
    let lock = Arc::new(RankedLock::new(Class::Thread, 0u64));
    let workers: std::vec::Vec<_> = (0..4)
        .map(|_| {
            let lock = Arc::clone(&lock);
            std::thread::spawn(move || {
                for _ in 0..10_000 {
                    *lock.lock() += 1;
                }
            })
        })
        .collect();
    workers.into_iter().for_each(|worker| worker.join().expect("worker"));
    assert_eq!(*lock.lock(), 40_000);
}

/// Seven harts ask for a held lock one after the other — each only once the line shows the one
/// before it waiting — and take it in exactly that order.
#[test]
fn waiters_take_in_the_order_they_arrived() {
    const WAITERS: usize = 7;
    let lock = RankedLock::new(Class::Space, std::vec::Vec::new());
    std::thread::scope(|harts| {
        let held = lock.lock();
        let waiters: std::vec::Vec<_> = (0..WAITERS)
            .map(|arrival| {
                let waiter = harts.spawn({
                    let lock = &lock;
                    move || lock.lock().push(arrival)
                });
                until("the waiter in the line", || queued(&lock) == arrival + 2);
                waiter
            })
            .collect();
        assert!(held.is_empty(), "nobody passed the holder");
        drop(held);
        waiters.into_iter().for_each(|waiter| waiter.join().expect("waiter"));
    });
    assert_eq!(*lock.lock(), (0..WAITERS).collect::<std::vec::Vec<_>>());
    assert_eq!(queued(&lock), 0);
}

/// A try finds the lock held and waited for, and then free but owed to a taker that has drawn
/// its ticket and not looked yet: `None` both times, and the line is as it was.
#[test]
fn test_reject_a_try_while_another_waits() {
    let lock = RankedLock::new(Class::Leaf, 0u32);
    std::thread::scope(|harts| {
        let held = lock.lock();
        let waiter = harts.spawn(|| *lock.lock() += 1);
        until("the waiter in the line", || queued(&lock) == 2);
        let refused = harts.spawn(|| lock.try_lock().is_none()).join().expect("try");
        assert!(refused, "held and waited for");
        assert_eq!(queued(&lock), 2, "the try drew no ticket");
        drop(held);
        waiter.join().expect("waiter");
    });
    assert_eq!(queued(&lock), 0);
    // The words of a lock between a release and its next taker's look: nobody holds it, and
    // it is not the try's to take.
    lock.next.fetch_add(1, Ordering::Relaxed);
    assert!(lock.try_lock().is_none(), "free, and owed to the one in the line");
    assert_eq!(queued(&lock), 1, "the try drew no ticket");
    // That taker's hold, over.
    lock.serving.fetch_add(1, Ordering::Release);
    assert_eq!(*lock.try_lock().expect("free, nobody waits"), 1);
}

/// A bounded take that could only wait in the line gives up instead: `None` after its looks,
/// the line as it was, and the lock goes to the one that waited.
#[test]
fn test_reject_a_bounded_take_that_would_queue() {
    let lock = RankedLock::new(Class::Console, 0u32);
    std::thread::scope(|harts| {
        let held = lock.lock();
        let refused = harts.spawn(|| lock.lock_within(1 << 10).is_none()).join().expect("take");
        assert!(refused, "held: a dead hart's hold gets `None`");
        assert_eq!(queued(&lock), 1, "the bounded take drew no ticket");
        let waiter = harts.spawn(|| *lock.lock() += 1);
        until("the waiter in the line", || queued(&lock) == 2);
        let refused = harts.spawn(|| lock.lock_within(1 << 10).is_none()).join().expect("take");
        assert!(refused, "held and waited for");
        assert_eq!(queued(&lock), 2, "the bounded take drew no ticket");
        drop(held);
        waiter.join().expect("waiter");
    });
    assert_eq!(queued(&lock), 0);
    assert_eq!(*lock.lock_within(0).expect("free, nobody waits"), 1);
}

/// Four takes from two below the last ticket: the second draws the last one, the third waits
/// behind it with ticket zero, the fourth is a try past the wrap.
#[test]
fn a_ticket_wraps() {
    let lock = RankedLock::new(Class::Leaf, 0u32);
    lock.next.store(usize::MAX - 1, Ordering::Relaxed);
    lock.serving.store(usize::MAX - 1, Ordering::Relaxed);
    *lock.lock() += 1;
    std::thread::scope(|harts| {
        let mut held = lock.lock();
        *held += 1;
        assert_eq!(lock.next.load(Ordering::Relaxed), 0, "the last ticket is drawn");
        let waiter = harts.spawn(|| *lock.lock() += 1);
        until("the waiter in the line", || queued(&lock) == 2);
        assert_eq!(lock.serving.load(Ordering::Relaxed), usize::MAX);
        assert_eq!(*held, 2, "ticket zero waits behind the last one");
        drop(held);
        waiter.join().expect("waiter");
    });
    let mut last = lock.try_lock().expect("free past the wrap");
    *last += 1;
    assert_eq!(*last, 4);
    drop(last);
    assert_eq!(lock.next.load(Ordering::Relaxed), 2);
    assert_eq!(queued(&lock), 0);
}

#[test]
fn the_wake_path_nests_and_a_key_orders_two_of_a_class() {
    let endpoint = RankedLock::new(Class::Ipc, ());
    let thread = RankedLock::new(Class::Thread, ());
    let (low, high) = (RankedLock::new(Class::RunQueue, ()), RankedLock::new(Class::RunQueue, ()));
    low.set_key(1);
    high.set_key(6);
    let _e = endpoint.lock();
    let _t = thread.lock();
    let _l = low.lock();
    let _h = high.lock();
}

#[test]
#[should_panic(expected = "lock rank inversion")]
fn test_reject_an_endpoint_taken_under_a_thread() {
    let endpoint = RankedLock::new(Class::Ipc, ());
    let thread = RankedLock::new(Class::Thread, ());
    let _t = thread.lock();
    let _e = endpoint.lock();
}

#[test]
#[should_panic(expected = "lock order within a class")]
fn test_reject_a_lower_run_queue_waited_for_under_a_higher() {
    let (low, high) = (RankedLock::new(Class::RunQueue, ()), RankedLock::new(Class::RunQueue, ()));
    low.set_key(1);
    high.set_key(6);
    let _h = high.lock();
    let _l = low.lock();
}

#[test]
fn a_thief_tries_a_lower_run_queue_and_never_waits() {
    let (low, high) = (RankedLock::new(Class::RunQueue, ()), RankedLock::new(Class::RunQueue, ()));
    low.set_key(1);
    high.set_key(6);
    let _h = high.lock();
    assert!(low.try_lock().is_some());
}
