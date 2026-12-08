// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The process's one lock type (TASK-0366 P1, RFC-0124 §3). Its word is the holder's
//! thread id, with one bit for "a thread waits":
//!   * free and uncontended: 0 → id by one compare-and-swap, id → 0 by one swap. No syscall.
//!   * contended: the comer sets the waiters bit and sleeps on the word, naming the holder —
//!     the kernel lets the holder run with the comer's time right until it lets go. An unlock
//!     that finds the bit wakes one.
//!   * a woken thread takes the lock like any other (no hand-off) and keeps the bit set:
//!     others may still sleep.
//!
//! Not reentrant, no poisoning (a panic ends the process). A thread that ends while it holds a
//! lock, or locks one it holds, is a defect the next waiter names — it never sleeps for ever
//! on a lock nobody will release.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (exclusion under eight host threads), `tests/uncontended.rs`
//! INVARIANTS:
//! - The word's low 30 bits are 0 exactly while nobody holds the lock.
//! - The waiters bit is set whenever a thread sleeps on the word.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use crate::park::{self, Woke};

/// The word's bits that are the holder's thread id (the kernel's owner mask).
const OWNER: u32 = (1 << 30) - 1;
/// A thread sleeps on the word.
const WAITERS: u32 = 1 << 31;

/// A lock around a `T`: one thread at a time.
pub struct Mutex<T: ?Sized> {
    word: AtomicU32,
    value: UnsafeCell<T>,
}

// SAFETY: the lock hands out `&mut T` to one thread at a time.
unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}
// SAFETY: as above.
unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}

impl<T> Mutex<T> {
    /// A free lock around `value`.
    pub const fn new(value: T) -> Self {
        Self { word: AtomicU32::new(0), value: UnsafeCell::new(value) }
    }

    /// The value, the lock consumed.
    pub fn into_inner(self) -> T {
        self.value.into_inner()
    }
}

impl<T: ?Sized> Mutex<T> {
    /// Takes the lock, sleeping while another thread holds it.
    pub fn lock(&self) -> MutexGuard<'_, T> {
        let me = park::thread_id();
        if self.word.compare_exchange(0, me, Ordering::Acquire, Ordering::Relaxed).is_err() {
            self.lock_contended(me);
        }
        MutexGuard { lock: self, not_send: PhantomData }
    }

    /// Takes the lock if it is free.
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        let me = park::thread_id();
        let mut word = self.word.load(Ordering::Relaxed);
        while word & OWNER == 0 {
            match self.word.compare_exchange_weak(
                word,
                me | (word & WAITERS),
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(MutexGuard { lock: self, not_send: PhantomData }),
                Err(now) => word = now,
            }
        }
        None
    }

    /// The value, by the exclusive borrow of the lock.
    pub fn get_mut(&mut self) -> &mut T {
        self.value.get_mut()
    }

    #[cold]
    fn lock_contended(&self, me: u32) {
        // Once this thread slept it takes the lock with the bit set: it cannot know whether
        // it was the last sleeper.
        let mut slept = 0;
        let mut word = self.word.load(Ordering::Relaxed);
        loop {
            if word & OWNER == 0 {
                match self.word.compare_exchange_weak(
                    word,
                    me | (word & WAITERS) | slept,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return,
                    Err(now) => word = now,
                }
                continue;
            }
            if word & WAITERS == 0 {
                if let Err(now) = self.word.compare_exchange_weak(
                    word,
                    word | WAITERS,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    word = now;
                    continue;
                }
                word |= WAITERS;
            }
            slept = WAITERS;
            if park::wait(&self.word, word, 0, true) == Woke::OwnerGone
                && self.word.load(Ordering::Relaxed) == word
            {
                // The word still names it: the holder is the caller itself, or a thread that
                // ended with the lock held. Nobody will release it.
                abandoned(word & OWNER, me);
            }
            word = self.word.load(Ordering::Relaxed);
        }
    }

    fn unlock(&self) {
        if self.word.swap(0, Ordering::Release) & WAITERS != 0 {
            park::wake(&self.word, 1);
        }
    }

    /// For a condition: the lock a guard belongs to.
    pub(crate) fn of<'a>(guard: &MutexGuard<'a, T>) -> &'a Self {
        guard.lock
    }
}

#[cold]
fn abandoned(holder: u32, me: u32) -> ! {
    if holder == me {
        panic!("a thread locked a Mutex it holds (thread {me})");
    }
    panic!("a thread ended while it held a Mutex (thread {holder})");
}

impl<T: Default> Default for Mutex<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// The lock, held: released when this is dropped.
#[must_use = "the lock is released as soon as the guard is dropped"]
pub struct MutexGuard<'a, T: ?Sized> {
    lock: &'a Mutex<T>,
    /// The word names the thread that took the lock: the guard stays with it.
    not_send: PhantomData<*const ()>,
}

// SAFETY: sharing the guard shares `&T`.
unsafe impl<T: ?Sized + Sync> Sync for MutexGuard<'_, T> {}

impl<T: ?Sized> Deref for MutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the guard is the proof that this thread holds the lock.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as above, and the guard is borrowed exclusively.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T: ?Sized> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.unlock();
    }
}
