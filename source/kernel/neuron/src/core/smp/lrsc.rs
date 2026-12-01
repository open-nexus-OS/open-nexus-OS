// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a neighbour does to an LR/SC (TASK-0330 P10): the board hung in cycle 5 while a
//! compare-and-swap loop shared its cache line with a lock word other harts swapped at; that they
//! broke its reservation was inferred. Here it is measured: the hart that runs the selftest adds
//! to a word, one LR/SC attempt at a time, while every other hart writes a word of the same line,
//! writes a word of another line, or only reads the same line — the question every `compare_
//! exchange` beside a lock byte stands on (a waiter reads, RFC-0102's spin discipline).
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal — selftest surface
//! TEST_COVERAGE: `KSELFTEST: lrsc neighbour (…)` (a measurement, no verdict; the board's is read)
//! INVARIANTS: whichever harts answer help, none is named; every wait is bounded; the measurement
//!   ends at its time bound and says how far it came

#![cfg(all(target_arch = "riscv64", target_os = "none"))]

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::{request_resched, secondaries_online};
use crate::sync::cache_line::CacheLine;

/// What the helping harts do.
const WRITE_SAME_LINE: usize = 1;
const WRITE_OTHER_LINE: usize = 2;
const READ_SAME_LINE: usize = 3;

/// The measured word and its neighbour on one line.
#[used]
#[link_section = ".data.cache_line"]
static PAIR: CacheLine<[AtomicU32; 2]> = CacheLine::new([AtomicU32::new(0), AtomicU32::new(0)]);
/// A word on a line of its own.
#[used]
#[link_section = ".data.cache_line"]
static FAR: CacheLine<AtomicU32> = CacheLine::new(AtomicU32::new(0));
/// What the helpers do now (0: nothing).
#[used]
#[link_section = ".data.cache_line"]
static MODE: CacheLine<AtomicUsize> = CacheLine::new(AtomicUsize::new(0));
static HELPING: AtomicUsize = AtomicUsize::new(0);

/// Additions per measurement.
const ADDS: u32 = 20_000;
/// The longest one measurement takes: a starved loop ends here and its count is printed.
const BOUND_NS: u64 = 50_000_000;

fn now() -> u64 {
    riscv::register::time::read() as u64
}

/// A parked hart's side: does what is asked until that changes. Called from the park loop.
pub(super) fn participate() {
    loop {
        let mode = MODE.load(Ordering::Acquire);
        if mode == 0 {
            return;
        }
        HELPING.fetch_add(1, Ordering::AcqRel);
        let word = if mode == WRITE_OTHER_LINE { &*FAR } else { &PAIR[1] };
        while MODE.load(Ordering::Relaxed) == mode {
            // Many accesses to one look at the mode: the mode's line is not the measured one.
            for _ in 0..64 {
                if mode == READ_SAME_LINE {
                    core::hint::black_box(word.load(Ordering::Relaxed));
                } else {
                    word.swap(1, Ordering::AcqRel);
                }
            }
        }
        HELPING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One measurement beside helpers in `mode`: `(us per 1000 additions, additions done, helpers)`.
fn measure(mode: usize) -> (u64, u32, usize) {
    let expected = secondaries_online().count();
    log_info!(target: "selftest", "KINIT: lrsc mode={} starts", mode);
    MODE.store(mode, Ordering::Release);
    for target in secondaries_online() {
        let _ = request_resched(target);
    }
    let bound = crate::hal::platform::ns_to_ticks(BOUND_NS);
    let asked = now();
    while HELPING.load(Ordering::Acquire) < expected && now().wrapping_sub(asked) < bound {
        core::hint::spin_loop();
    }
    let helpers = HELPING.load(Ordering::Acquire);
    let (begun, mut done, mut attempts) = (now(), 0, 0u32);
    while done < ADDS {
        done += u32::from(add_once(&PAIR[0]));
        attempts = attempts.wrapping_add(1);
        if attempts % 256 == 0 && now().wrapping_sub(begun) >= bound {
            break;
        }
    }
    let ticks = now().wrapping_sub(begun);
    MODE.store(0, Ordering::Release);
    let left = now();
    while HELPING.load(Ordering::Acquire) != 0 && now().wrapping_sub(left) < bound {
        core::hint::spin_loop();
    }
    let us = ticks / crate::trap::budgets::ticks_per_us().max(1);
    log_info!(
        target: "selftest",
        "KINIT: lrsc mode={} us={} done={} attempts={} helpers={}",
        mode,
        us,
        done,
        attempts,
        helpers
    );
    (us.saturating_mul(1_000) / u64::from(done.max(1)), done, helpers)
}

/// One load-reserved and one store-conditional; whether the store took. Not a `compare_exchange`,
/// weak or not: the compiler makes of either a loop that ends only when the store takes, and a
/// starved one hung the boot where a bound was meant to end it (board cycle A, 2026-12-01).
fn add_once(word: &AtomicU32) -> bool {
    let failed: usize;
    // SAFETY: `word` is a live, aligned word only written atomically; no stack or flags.
    unsafe {
        core::arch::asm!(
            "lr.w.aq {seen}, ({at})",
            "addiw {seen}, {seen}, 1",
            "sc.w.rl {failed}, {seen}, ({at})",
            at = in(reg) word.as_ptr(),
            seen = out(reg) _,
            failed = lateout(reg) failed,
            options(nostack),
        );
    }
    failed == 0
}

/// The boot's measurement, with the other harts still parked.
pub(crate) fn selftest_lrsc() {
    let (shared, shared_n, helpers) = measure(WRITE_SAME_LINE);
    let (padded, padded_n, _) = measure(WRITE_OTHER_LINE);
    let (readers, readers_n, _) = measure(READ_SAME_LINE);
    log_info!(
        target: "selftest",
        "KSELFTEST: lrsc neighbour (shared_us={} padded_us={} readers_us={} per=1000 done={}/{}/{} of={} helpers={})",
        shared,
        padded,
        readers,
        shared_n,
        padded_n,
        readers_n,
        ADDS,
        helpers
    );
}
