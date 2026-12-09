// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Where a thread sleeps on a word and is woken through it — the one seam between
//! the locks and the system. On the device: the kernel's `futex_wait`/`futex_wake`
//! (RFC-0124 §2). On the host: a table of waiters behind one standard mutex and condition,
//! with the same contract — a wait is taken only while the word holds the expected value, a
//! wake counts the waiters it took, a wake may be for nothing.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: through the locks (`tests.rs`)

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// How a wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Woke {
    /// A wake through the word — or nothing: the caller looks at its condition again.
    Woken,
    /// The word held another value: nothing was waited for.
    Changed,
    /// The deadline passed.
    TimedOut,
    /// The word names an owner that is no other live thread of the process.
    OwnerGone,
}

static CALLS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn calls() -> usize {
    CALLS.load(Ordering::Relaxed)
}

/// Sleeps while `word` holds `expected`, until a wake or `deadline_ns` (0: none). With
/// `owner` the word's low 30 bits name the thread that will wake the caller.
pub(crate) fn wait(word: &AtomicU32, expected: u32, deadline_ns: u64, owner: bool) -> Woke {
    CALLS.fetch_add(1, Ordering::Relaxed);
    sys::wait(word, expected, deadline_ns, owner)
}

/// Wakes up to `n` threads that sleep on `word`; how many.
pub(crate) fn wake(word: &AtomicU32, n: usize) -> usize {
    CALLS.fetch_add(1, Ordering::Relaxed);
    sys::wake(word, n)
}

pub(crate) use sys::{now_ns, thread_id};

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod sys {
    use core::sync::atomic::AtomicU32;

    use nexus_abi::{futex, AbiError};

    use super::Woke;

    pub(crate) fn wait(word: &AtomicU32, expected: u32, deadline_ns: u64, owner: bool) -> Woke {
        let out = if owner {
            futex::wait_for_owner(word, expected, deadline_ns)
        } else {
            futex::wait(word, expected, deadline_ns)
        };
        match out {
            Ok(()) => Woke::Woken,
            Err(AbiError::WouldBlock) => Woke::Changed,
            Err(AbiError::TimedOut) => Woke::TimedOut,
            Err(AbiError::NoSuchPid) => Woke::OwnerGone,
            // A refusal no lock of this crate can cause (its words are its own aligned statics
            // and fields, it passes no unknown flag — RFC-0124's `Address`/`Flags`): the
            // process is broken, so it ends with a line and its supervisor decides. Looking
            // again would spin on the same refusal (TASK-0370 P0: never a yield).
            Err(_) => {
                let _ =
                    nexus_abi::debug_println("nexus-sync: FAIL kernel refused a lock-word wait");
                nexus_abi::exit(70)
            }
        }
    }

    pub(crate) fn wake(word: &AtomicU32, n: usize) -> usize {
        futex::wake(word, n).unwrap_or(0)
    }

    /// The calling thread's id: what a lock's word names (below 2^30).
    pub(crate) fn thread_id() -> u32 {
        nexus_abi::thread::current().id()
    }

    pub(crate) fn now_ns() -> u64 {
        nexus_abi::nsec().unwrap_or(0)
    }
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod sys {
    use core::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
    use std::time::{Duration, Instant};
    use std::vec::Vec;

    use super::Woke;

    /// The waiters: the word each sleeps on (its address) and its ticket, in arrival order.
    struct Waiters {
        asleep: Vec<(usize, u64)>,
        next_ticket: u64,
    }

    static WAITERS: Mutex<Waiters> = Mutex::new(Waiters { asleep: Vec::new(), next_ticket: 0 });
    static WAKE: Condvar = Condvar::new();

    fn waiters() -> MutexGuard<'static, Waiters> {
        WAITERS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn key(word: &AtomicU32) -> usize {
        word as *const AtomicU32 as usize
    }

    pub(crate) fn wait(word: &AtomicU32, expected: u32, deadline_ns: u64, _owner: bool) -> Woke {
        let mut table = waiters();
        // Read under the table's lock, which every wake takes: a waker that changed the word
        // first is seen here, one that changes it after finds this waiter in the table.
        if word.load(Ordering::SeqCst) != expected {
            return Woke::Changed;
        }
        let ticket = table.next_ticket;
        table.next_ticket += 1;
        table.asleep.push((key(word), ticket));
        loop {
            if !table.asleep.iter().any(|waiter| waiter.1 == ticket) {
                return Woke::Woken;
            }
            if deadline_ns == 0 {
                table = WAKE.wait(table).unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            let left = deadline_ns.saturating_sub(now_ns());
            if left == 0 {
                table.asleep.retain(|waiter| waiter.1 != ticket);
                return Woke::TimedOut;
            }
            table = WAKE
                .wait_timeout(table, Duration::from_nanos(left))
                .map_or_else(|poisoned| poisoned.into_inner().0, |(table, _)| table);
        }
    }

    pub(crate) fn wake(word: &AtomicU32, n: usize) -> usize {
        let mut table = waiters();
        let key = key(word);
        let mut woke = 0;
        table.asleep.retain(|waiter| {
            let take = waiter.0 == key && woke < n;
            woke += usize::from(take);
            !take
        });
        if woke != 0 {
            WAKE.notify_all();
        }
        woke
    }

    pub(crate) fn thread_id() -> u32 {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        std::thread_local! {
            static ID: u32 = NEXT.fetch_add(1, Ordering::Relaxed);
        }
        ID.with(|id| *id)
    }

    /// Nanoseconds since the process first asked — the clock a deadline is given on.
    pub(crate) fn now_ns() -> u64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
    }
}
