// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg_attr(not(test), no_std)]
//! CONTEXT: The locks and threads of a process (TASK-0366 P1, RFC-0124): `Mutex`, `Condvar`,
//! `Once`, `thread::spawn` → `JoinHandle`. One algorithm on the device and on the host; only
//! where a thread sleeps differs (`park`): the kernel's wait on a word (`futex_wait` 77 /
//! `futex_wake` 78) on the device, a waiter table over the standard library on the host — so
//! the host tests run the locks the device runs.
//!
//! An uncontended lock and unlock are one atomic operation each in the process's own memory:
//! no syscall ([`kernel_waits`] counts the ones made). A lock's word names its holder, so the
//! kernel lets the holder run with a waiter's time right (RFC-0124 §3).
//!
//! No lock here spins: a holder that is preempted stalls nobody's hart.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! PUBLIC API: Mutex, MutexGuard, Condvar, Once, thread::{spawn, spawn_with_stack, JoinHandle,
//!   current_id}, word::{wait, wake, now_ns, Woke}, kernel_waits
//! DEPENDS_ON: nexus-abi (futex, thread)
//! TEST_COVERAGE: `src/tests.rs` (host threads: exclusion, condition, once, join),
//!   `tests/uncontended.rs` (no kernel call without contention); `SELFTEST: thread lib ok`
//! ADR: docs/adr/0016-kernel-libs-architecture.md
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

extern crate alloc;
#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
extern crate std;

mod condvar;
mod mutex;
mod once;
mod park;
pub mod thread;

pub use condvar::Condvar;
pub use mutex::{Mutex, MutexGuard};
pub use once::Once;

/// Waiting on a word of the process's own memory, for a runtime structure that is not a lock
/// (the workpool's job word and done word): the seam the locks themselves sleep through, so
/// such a structure runs the same on the device and on the host.
pub mod word {
    use core::sync::atomic::AtomicU32;

    pub use crate::park::Woke;

    /// Sleeps while `word` holds `expected`, until a wake or `deadline_ns` (a time of
    /// [`now_ns`]; 0: none). The check and the sleep are one step: a wake that follows a
    /// change of the word is never lost. A return says nothing by itself — the caller looks
    /// at its condition again.
    pub fn wait(word: &AtomicU32, expected: u32, deadline_ns: u64) -> Woke {
        crate::park::wait(word, expected, deadline_ns, false)
    }

    /// Wakes up to `n` threads that sleep on `word`; how many.
    pub fn wake(word: &AtomicU32, n: usize) -> usize {
        crate::park::wake(word, n)
    }

    /// The clock a deadline is a time of, in nanoseconds.
    #[must_use]
    pub fn now_ns() -> u64 {
        crate::park::now_ns()
    }
}

/// How often a lock of this process went to the kernel — to sleep or to wake — since it
/// started. An uncontended lock and unlock add nothing.
#[must_use]
pub fn kernel_waits() -> usize {
    park::calls()
}

#[cfg(test)]
mod tests;
