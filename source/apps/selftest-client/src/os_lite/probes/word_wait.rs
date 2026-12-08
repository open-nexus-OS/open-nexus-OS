// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Waiting on a word and waking through it (TASK-0364 P3, RFC-0124 §2–§3) — the two
//! syscalls proven from userspace, on threads of this harness:
//!   * `wait_wake_proof` -- a wait on a word that holds another value is told so; a wait with
//!     a deadline ends there, not before; three threads sleep on one word, a wake of one wakes
//!     exactly one, a wake of the rest wakes two, a wake of nobody counts zero. The word holds
//!     the expected value throughout: what ends a wait is the wake, not the word.
//!   * `refusals_proof` -- what a wait is refused for: a word that is no aligned word of the
//!     caller's mapped memory (`test_reject_futex_on_unmapped_word`), and an owner word that
//!     names nobody, the caller itself, a thread of another process
//!     (`test_reject_futex_owner_outside_the_process`) or a thread that has ended.
//!   * `owner_proof` -- a thread waits on a lock word that names its holder and is woken by
//!     it.
//!   That the holder RUNS with the waiter's time right meanwhile is proven where a time right
//!   is at hand — on the scheduler's own paths (`KSELFTEST: futex pi ok`); the harness holds
//!   none.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) and the board — `SELFTEST: futex ok`,
//!   `SELFTEST: futex refusals ok`, `SELFTEST: futex owner ok`.
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

use core::sync::atomic::{AtomicU32, Ordering};

use nexus_abi::{futex, thread, yield_, AbiError};

use crate::markers::{self, emit_line};

const STACK_BYTES: usize = thread::STACK_MIN;
/// How long a step waits for the other threads (a live thread answers in microseconds).
const WAIT_NS: u64 = 5_000_000_000;
/// The deadline of the wait that is meant to end by it.
const TIMEOUT_NS: u64 = 2_000_000;
/// Yields after a wake of one, in which no second thread may come back.
const SETTLE_YIELDS: usize = 256;
const SLEEPERS: u32 = 3;

fn now() -> u64 {
    nexus_abi::nsec().unwrap_or(u64::MAX)
}

fn reached(counter: &AtomicU32, target: u32) -> bool {
    let deadline = now().saturating_add(WAIT_NS);
    while counter.load(Ordering::Acquire) < target {
        if now() > deadline {
            return false;
        }
        let _ = yield_();
    }
    true
}

/// Wakes through `word` until `target` threads were woken in all — a thread that announced
/// itself may not be among the waiters yet. `None`: a wake was refused, or more woke than
/// were asked for, or the threads never came.
fn wake_exactly(word: &AtomicU32, target: usize) -> Option<()> {
    let deadline = now().saturating_add(WAIT_NS);
    let mut woke = 0;
    while woke < target {
        woke += futex::wake(word, target - woke).ok()?;
        if now() > deadline {
            return None;
        }
        let _ = yield_();
    }
    (woke == target).then_some(())
}

fn joined(started: Result<u32, AbiError>) -> bool {
    started.is_ok_and(|pid| matches!(nexus_abi::wait(pid as i32), Ok((_, 0))))
}

// ——— wait, wake n, timeout ———

/// Holds 0 from the first wait to the last wake.
static WORD: AtomicU32 = AtomicU32::new(0);
static ASLEEP: AtomicU32 = AtomicU32::new(0);
static WOKEN: AtomicU32 = AtomicU32::new(0);

extern "C" fn sleeper(_arg: usize) {
    ASLEEP.fetch_add(1, Ordering::AcqRel);
    if futex::wait(&WORD, 0, now().saturating_add(WAIT_NS)).is_ok() {
        WOKEN.fetch_add(1, Ordering::AcqRel);
    }
}

fn changed_word_is_told() -> bool {
    futex::wait(&WORD, 1, 0) == Err(AbiError::WouldBlock)
}

fn deadline_ends_the_wait() -> bool {
    let begin = now();
    let late = futex::wait(&WORD, 0, begin.saturating_add(TIMEOUT_NS));
    let waited = now().saturating_sub(begin) >= TIMEOUT_NS;
    // A deadline that has passed already ends the wait before it begins.
    late == Err(AbiError::TimedOut) && waited && futex::wait(&WORD, 0, 1) == Err(AbiError::TimedOut)
}

fn wake_counts() -> bool {
    ASLEEP.store(0, Ordering::Release);
    WOKEN.store(0, Ordering::Release);
    let threads = [(); SLEEPERS as usize].map(|()| thread::spawn(sleeper, 0, STACK_BYTES));
    let mut exact = reached(&ASLEEP, SLEEPERS) && wake_exactly(&WORD, 1).is_some();
    exact &= reached(&WOKEN, 1);
    for _ in 0..SETTLE_YIELDS {
        let _ = yield_();
    }
    exact &= WOKEN.load(Ordering::Acquire) == 1;
    exact &= wake_exactly(&WORD, SLEEPERS as usize - 1).is_some();
    // Joined whatever the verdict: no thread of the proof outlives it.
    let mut ended = true;
    for started in threads {
        ended &= joined(started);
    }
    exact
        && ended
        && WOKEN.load(Ordering::Acquire) == SLEEPERS
        && futex::wake(&WORD, usize::MAX) == Ok(0)
}

pub(crate) fn wait_wake_proof() {
    WORD.store(0, Ordering::Release);
    emit_line(match (changed_word_is_told(), deadline_ends_the_wait(), wake_counts()) {
        (true, true, true) => markers::M_SELFTEST_FUTEX_OK,
        (false, ..) => markers::M_SELFTEST_FUTEX_FAIL_CHANGED_WORD,
        (true, false, _) => markers::M_SELFTEST_FUTEX_FAIL_TIMEOUT,
        (true, true, false) => markers::M_SELFTEST_FUTEX_FAIL_WAKE_COUNT,
    });
}

// ——— refusals ———

/// In the band between the fixed mappings and the kernel's mapping window: no address space
/// has a page there.
const UNMAPPED_WORD: usize = 0x4800_0000;
/// Above every user address.
const KERNEL_WORD: usize = 0xffff_ffc0_0000_0000;

static OWNED: AtomicU32 = AtomicU32::new(0);

extern "C" fn ends_at_once(_arg: usize) {}

fn no_word(addr: usize) -> bool {
    futex::wait_at(addr as *const AtomicU32, 0, 0) == Err(AbiError::BadAddress)
}

fn no_owner(word: u32) -> bool {
    OWNED.store(word, Ordering::Release);
    futex::wait_for_owner(&OWNED, word, 0) == Err(AbiError::NoSuchPid)
}

pub(crate) fn refusals_proof() {
    // test_reject_futex_on_unmapped_word — and a word that is none: null, unaligned, the
    // kernel's.
    let words = no_word(UNMAPPED_WORD)
        && no_word(0)
        && no_word(core::ptr::addr_of!(OWNED) as usize + 1)
        && no_word(KERNEL_WORD);
    // test_reject_futex_owner_outside_the_process: nobody, the caller, the first tasks of the
    // system (init and what it started first — other processes, alive), a thread that ended.
    let me = nexus_abi::pid().unwrap_or(0);
    let ended = thread::spawn(ends_at_once, 0, STACK_BYTES).ok();
    let gone = ended.filter(|pid| matches!(nexus_abi::wait(*pid as i32), Ok((_, 0))));
    let owners = me != 0
        && no_owner(0)
        && no_owner(me)
        && no_owner(1)
        && no_owner(2)
        && gone.is_some_and(no_owner);
    OWNED.store(0, Ordering::Release);
    emit_line(match (words, owners) {
        (true, true) => markers::M_SELFTEST_FUTEX_REFUSALS_OK,
        (false, _) => markers::M_SELFTEST_FUTEX_REFUSALS_FAIL_WORD,
        (true, false) => markers::M_SELFTEST_FUTEX_REFUSALS_FAIL_OWNER,
    });
}

// ——— the owner word ———

/// A lock word: its holder's thread id while it is held.
static LOCK: AtomicU32 = AtomicU32::new(0);
static CONTENDS: AtomicU32 = AtomicU32::new(0);
static GOT_WOKEN: AtomicU32 = AtomicU32::new(0);

extern "C" fn contender(holder: usize) {
    CONTENDS.fetch_add(1, Ordering::AcqRel);
    let deadline = now().saturating_add(WAIT_NS);
    if futex::wait_for_owner(&LOCK, holder as u32, deadline).is_ok() {
        GOT_WOKEN.fetch_add(1, Ordering::AcqRel);
    }
}

pub(crate) fn owner_proof() {
    CONTENDS.store(0, Ordering::Release);
    GOT_WOKEN.store(0, Ordering::Release);
    let me = nexus_abi::pid().unwrap_or(0);
    LOCK.store(me, Ordering::Release);
    let started = thread::spawn(contender, me as usize, STACK_BYTES);
    // The holder's wake finds the contender asleep on the word that names it — the count is
    // the proof that the wait was taken — and lets go after.
    let slept = me != 0 && reached(&CONTENDS, 1) && wake_exactly(&LOCK, 1).is_some();
    LOCK.store(0, Ordering::Release);
    let _ = futex::wake(&LOCK, usize::MAX);
    let ended = joined(started);
    emit_line(match (slept, ended && GOT_WOKEN.load(Ordering::Acquire) == 1) {
        (true, true) => markers::M_SELFTEST_FUTEX_OWNER_OK,
        (false, _) => markers::M_SELFTEST_FUTEX_OWNER_FAIL_NOT_WAITING,
        (true, false) => markers::M_SELFTEST_FUTEX_OWNER_FAIL_NOT_WOKEN,
    });
}
