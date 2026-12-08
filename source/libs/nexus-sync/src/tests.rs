// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The locks under real host threads — the algorithm the device runs, parked through
//! the host's waiter table (`park`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::vec::Vec;

use crate::{thread, Condvar, Mutex, Once};

const THREADS: usize = 8;

fn joined<T: Send + 'static>(
    count: usize,
    body: impl Fn(usize) -> T + Send + Sync + 'static,
) -> Vec<T> {
    let body = Arc::new(body);
    let started: Vec<_> = (0..count)
        .map(|idx| {
            let body = body.clone();
            thread::spawn(move || body(idx)).expect("spawn")
        })
        .collect();
    started.into_iter().map(|handle| handle.join().expect("join")).collect()
}

#[test]
fn a_guard_gives_exclusive_access() {
    let lock = Mutex::new(1_u32);
    *lock.lock() += 1;
    assert_eq!(*lock.lock(), 2);
    assert_eq!(lock.into_inner(), 2);
}

#[test]
fn eight_threads_never_hold_the_lock_together() {
    const ROUNDS: usize = 20_000;
    // A plain read-modify-write under the lock: a lost update shows in the sum, a second
    // holder in the witness.
    let state = Arc::new((Mutex::new(0_usize), AtomicU32::new(0)));
    let seen = state.clone();
    let overlaps = joined(THREADS, move |_| {
        let mut overlaps = 0;
        for _ in 0..ROUNDS {
            let mut sum = seen.0.lock();
            overlaps += usize::from(seen.1.swap(1, Ordering::SeqCst) != 0);
            *sum += 1;
            seen.1.store(0, Ordering::SeqCst);
        }
        overlaps
    });
    assert_eq!(overlaps.iter().sum::<usize>(), 0, "two threads held the lock at once");
    assert_eq!(*state.0.lock(), THREADS * ROUNDS);
}

#[test]
fn try_lock_takes_only_a_free_lock() {
    let lock = Arc::new(Mutex::new(()));
    let held = lock.lock();
    let other = lock.clone();
    let refused = thread::spawn(move || other.try_lock().is_none()).expect("spawn").join();
    assert_eq!(refused, Ok(true), "a held lock was taken");
    drop(held);
    assert!(lock.try_lock().is_some());
}

#[test]
fn a_thread_returns_its_value_at_the_join() {
    let ids = joined(THREADS, |idx| (idx, thread::current_id()));
    for (at, (idx, id)) in ids.iter().enumerate() {
        assert_eq!(*idx, at);
        assert_ne!(*id, 0);
        assert_ne!(*id, thread::current_id(), "a thread has an id of its own");
    }
    let mut distinct: Vec<u32> = ids.iter().map(|pair| pair.1).collect();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), THREADS);
}

#[test]
fn a_condition_carries_every_item_from_producers_to_consumers() {
    const ITEMS: usize = 2_000;
    struct Queue {
        items: Mutex<(VecDeque<usize>, bool)>,
        filled: Condvar,
    }
    let queue =
        Arc::new(Queue { items: Mutex::new((VecDeque::new(), false)), filled: Condvar::new() });
    let taking = queue.clone();
    let consumers: Vec<_> = (0..4)
        .map(|_| {
            let queue = taking.clone();
            thread::spawn(move || {
                let mut sum = 0;
                let mut items = queue.items.lock();
                loop {
                    match items.0.pop_front() {
                        Some(item) => sum += item,
                        None if items.1 => return sum,
                        None => items = queue.filled.wait(items),
                    }
                }
            })
            .expect("spawn")
        })
        .collect();
    let giving = queue.clone();
    joined(4, move |producer| {
        for item in 0..ITEMS {
            giving.items.lock().0.push_back(producer * ITEMS + item);
            giving.filled.notify_one();
        }
    });
    queue.items.lock().1 = true;
    queue.filled.notify_all();
    let total: usize = consumers.into_iter().map(|c| c.join().expect("join")).sum();
    assert_eq!(total, (0..4 * ITEMS).sum::<usize>());
}

#[test]
fn a_wait_with_a_deadline_ends_there() {
    let lock = Mutex::new(());
    let never = Condvar::new();
    let begin = Condvar::now_ns();
    let (_guard, timed_out) = never.wait_until(lock.lock(), begin + 20_000_000);
    assert!(timed_out);
    assert!(Condvar::now_ns() - begin >= 20_000_000);
}

#[test]
fn once_runs_once_and_everyone_returns_after_it() {
    let state = Arc::new((Once::new(), AtomicUsize::new(0)));
    let seen = state.clone();
    let after = joined(THREADS, move |_| {
        seen.0.call_once(|| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            seen.1.fetch_add(1, Ordering::SeqCst);
        });
        seen.1.load(Ordering::SeqCst)
    });
    assert!(after.iter().all(|runs| *runs == 1), "a caller returned before the run was over");
    assert!(state.0.is_done());
}
