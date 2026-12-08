// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What a thread owns and how it starts and ends (TASK-0364 P4, RFC-0124 §4) —
//! proven from userspace, on threads of this harness:
//!   * `tls_proof` -- the thread pointer is a thread's own: the kernel starts two threads
//!     with `tp` 0, the runtime points each at its control block on its own stack, and each
//!     reads the same value after every one of its yields, hopping over the CPUs it may run
//!     on — three threads, three blocks, and the first thread's `tp` is what it was.
//!   * `join_proof` -- `thread::exit(status)` ends one thread and `wait` answers that
//!     status; the kernel takes the stack back at the join: the next thread of the same size
//!     starts on the same pages.
//!   * `stack_bounds_proof` -- the kernel makes the stack, so it bounds the size asked for:
//!     below the floor and above the ceiling is refused (never clamped), the ceiling itself
//!     starts a thread.
//!   What a thread does to its PROCESS (a write below its stack, `exit`) is proven on child
//!   processes in the exec phase (`SELFTEST: thread stack guard ok`, `… thread exit ends
//!   process ok`).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) and the board — `SELFTEST: thread tls ok`,
//!   `SELFTEST: thread join ok`, `SELFTEST: thread stack bounds ok`.
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use nexus_abi::sched::{self, CpuSet};
use nexus_abi::{thread, yield_, AbiError};

use super::unitsoak::{next_cpu, pin};
use crate::markers::{self, emit_line};

const PAGE: usize = 4096;
const STACK_BYTES: usize = thread::STACK_MIN;
/// How long the first thread waits for the others (a live thread answers in microseconds).
const WAIT_NS: u64 = 5_000_000_000;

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

// ——— the thread pointer ———

/// Yields of a thread holding its word.
const TP_ROUNDS: usize = 512;
/// The thread moves to its next CPU every this many yields.
const TP_HOP_EVERY: usize = 16;
/// A thread's verdict: 0 none yet.
const TP_KEPT: u32 = 1;
const TP_LOST: u32 = 2;
const TP_NOT_FRESH: u32 = 3;

static TP_PRESENT: AtomicU32 = AtomicU32::new(0);
static TP_VERDICT: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
/// What each thread's `tp` held (0: none ran).
static TP_OF: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

fn tp() -> usize {
    let word: usize;
    // SAFETY: reads one register into another; no memory, no stack.
    unsafe {
        core::arch::asm!("mv {0}, tp", out(reg) word, options(nomem, nostack, preserves_flags));
    }
    word
}

extern "C" fn tls_thread(idx: usize) {
    // The kernel started the thread with `tp` 0; the runtime's trampoline pointed it at the
    // thread's control block, at the top of its own stack (TASK-0366 P1).
    let block = thread::current();
    let mine = tp();
    let fresh = block.tp_at_start() == 0 && mine == core::ptr::from_ref(block) as usize;
    if let Some(slot) = TP_OF.get(idx) {
        slot.store(mine, Ordering::Release);
    }
    TP_PRESENT.fetch_add(1, Ordering::AcqRel);
    // Both hold their word before either checks it: the two run side by side.
    let both = reached(&TP_PRESENT, 2);
    let set = sched::get_affinity().map_or(0, CpuSet::bits);
    let mut cpu = set.trailing_zeros().min(63);
    let mut kept = both;
    for round in 0..TP_ROUNDS {
        if round % TP_HOP_EVERY == 0 && set.count_ones() > 1 {
            cpu = next_cpu(set, cpu);
            let _ = pin(cpu);
        }
        let _ = yield_();
        kept &= tp() == mine;
    }
    let verdict = match (fresh, kept) {
        (false, _) => TP_NOT_FRESH,
        (true, true) => TP_KEPT,
        (true, false) => TP_LOST,
    };
    if let Some(slot) = TP_VERDICT.get(idx) {
        slot.store(verdict, Ordering::Release);
    }
}

pub(crate) fn tls_proof() {
    TP_PRESENT.store(0, Ordering::Release);
    for verdict in &TP_VERDICT {
        verdict.store(0, Ordering::Release);
    }
    // The first thread's block is asked for before the others start: its `tp` is set then.
    let mine = core::ptr::from_ref(thread::current()) as usize;
    let threads =
        [thread::spawn(tls_thread, 0, STACK_BYTES), thread::spawn(tls_thread, 1, STACK_BYTES)];
    let mut joined = true;
    for started in &threads {
        joined &= matches!(started, Ok(pid) if matches!(nexus_abi::wait(*pid as i32), Ok((_, 0))));
    }
    let verdicts = [TP_VERDICT[0].load(Ordering::Acquire), TP_VERDICT[1].load(Ordering::Acquire)];
    let of = [TP_OF[0].load(Ordering::Acquire), TP_OF[1].load(Ordering::Acquire)];
    // Three threads, three blocks — and the first thread's register is what it was.
    let own = of[0] != of[1] && of[0] != mine && of[1] != mine && tp() == mine;
    emit_line(match (joined, verdicts, own) {
        (false, ..) => markers::M_SELFTEST_THREAD_TLS_FAIL_THREADS,
        (true, [TP_KEPT, TP_KEPT], true) => markers::M_SELFTEST_THREAD_TLS_OK,
        (true, [a, b], _) if a == TP_NOT_FRESH || b == TP_NOT_FRESH => {
            markers::M_SELFTEST_THREAD_TLS_FAIL_NOT_ZERO_AT_START
        }
        (true, ..) => markers::M_SELFTEST_THREAD_TLS_FAIL_LOST,
    });
}

// ——— join ———

/// The page of the joining thread's first frame (0: none ran).
static JOIN_STACK_PAGE: AtomicUsize = AtomicUsize::new(0);

extern "C" fn join_thread(status: usize) {
    let local = 0u8;
    let page = core::ptr::addr_of!(local) as usize & !(PAGE - 1);
    JOIN_STACK_PAGE.store(page, Ordering::Release);
    thread::exit(status as i32);
}

/// One thread that ends itself with `status`: the page its stack lay on, if the join answered
/// that status.
fn joined_on(status: i32) -> Option<usize> {
    JOIN_STACK_PAGE.store(0, Ordering::Release);
    let pid = thread::spawn(join_thread, status as usize, STACK_BYTES).ok()?;
    let answer = nexus_abi::wait(pid as i32).ok()?;
    let page = JOIN_STACK_PAGE.load(Ordering::Acquire);
    (answer == (pid, status) && page != 0).then_some(page)
}

pub(crate) fn join_proof() {
    emit_line(match (joined_on(7), joined_on(9)) {
        (Some(first), Some(second)) if first == second => markers::M_SELFTEST_THREAD_JOIN_OK,
        (Some(_), Some(_)) => markers::M_SELFTEST_THREAD_JOIN_FAIL_STACK_NOT_GIVEN_BACK,
        _ => markers::M_SELFTEST_THREAD_JOIN_FAIL_STATUS,
    });
}

// ——— the stack's bounds ———

static BOUNDS_RAN: AtomicU32 = AtomicU32::new(0);

extern "C" fn bounds_thread(_arg: usize) {
    BOUNDS_RAN.fetch_add(1, Ordering::AcqRel);
}

fn refused(stack_bytes: usize) -> bool {
    matches!(thread::spawn(bounds_thread, 0, stack_bytes), Err(AbiError::InvalidArgument))
}

pub(crate) fn stack_bounds_proof() {
    BOUNDS_RAN.store(0, Ordering::Release);
    let outside = refused(0)
        && refused(thread::STACK_MIN - PAGE)
        && refused(thread::STACK_MAX + 1)
        && refused(usize::MAX);
    // The ceiling itself is a stack: its pages cost a frame when they are touched.
    let ceiling = thread::spawn(bounds_thread, 0, thread::STACK_MAX)
        .is_ok_and(|pid| matches!(nexus_abi::wait(pid as i32), Ok((_, 0))));
    let ran = BOUNDS_RAN.load(Ordering::Acquire);
    emit_line(match (outside, ceiling, ran) {
        (true, true, 1) => markers::M_SELFTEST_THREAD_STACK_BOUNDS_OK,
        (false, ..) => markers::M_SELFTEST_THREAD_STACK_BOUNDS_FAIL_NOT_REFUSED,
        _ => markers::M_SELFTEST_THREAD_STACK_BOUNDS_FAIL_CEILING,
    });
}
