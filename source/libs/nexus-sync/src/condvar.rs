// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A condition threads wait for under a [`Mutex`] (TASK-0366 P1). Its word is a
//! sequence: a wait reads it while it still holds the lock, releases the lock and sleeps while
//! the word is what it read; a notify moves the word and wakes. A notify with nobody waiting
//! is one atomic operation and no syscall.
//!
//! A wait may return for nothing: the caller checks its condition in a loop.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (a queue between host threads; `notify_one` wakes one)
//! INVARIANTS: a waiter counts itself before it releases the lock, so a notifier that changed
//!   the condition under that lock either is seen by the waiter's check or sees the count.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::mutex::{Mutex, MutexGuard};
use crate::park::{self, Woke};

/// A condition variable.
pub struct Condvar {
    seq: AtomicU32,
    waiting: AtomicU32,
}

impl Condvar {
    /// A condition nobody waits for.
    pub const fn new() -> Self {
        Self { seq: AtomicU32::new(0), waiting: AtomicU32::new(0) }
    }

    /// Releases the lock, sleeps until a notify, takes the lock again.
    pub fn wait<'a, T: ?Sized>(&self, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        self.wait_until(guard, 0).0
    }

    /// [`Condvar::wait`] with a deadline (absolute nanoseconds of the system clock; 0: none).
    /// `true`: the deadline passed.
    pub fn wait_until<'a, T: ?Sized>(
        &self,
        guard: MutexGuard<'a, T>,
        deadline_ns: u64,
    ) -> (MutexGuard<'a, T>, bool) {
        let lock = Mutex::of(&guard);
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let seq = self.seq.load(Ordering::SeqCst);
        drop(guard);
        let woke = park::wait(&self.seq, seq, deadline_ns, false);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        (lock.lock(), woke == Woke::TimedOut)
    }

    /// Wakes one waiter.
    pub fn notify_one(&self) {
        self.notify(1);
    }

    /// Wakes every waiter.
    pub fn notify_all(&self) {
        self.notify(usize::MAX);
    }

    fn notify(&self, n: usize) {
        self.seq.fetch_add(1, Ordering::SeqCst);
        if self.waiting.load(Ordering::SeqCst) != 0 {
            park::wake(&self.seq, n);
        }
    }

    /// The system clock a deadline is given on (nanoseconds).
    #[must_use]
    pub fn now_ns() -> u64 {
        park::now_ns()
    }
}

impl Default for Condvar {
    fn default() -> Self {
        Self::new()
    }
}
