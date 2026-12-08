// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the service heap under threads (TASK-0366 P2, RFC-0124) — every service's allocator
//! with a magazine per thread, proven on threads of this harness:
//!   * `steady_proof` -- with the working set once reached, passes of threads that allocate,
//!     free their own blocks and free each other's move the base heap not one byte: what a
//!     thread parks comes back to the others when it ends, a block freed by another thread than
//!     its allocator's returns to circulation, no free is refused, and every block still holds
//!     its owner's bytes when it is freed.
//!   * `scale` -- the same allocate/free pairs on one thread, then on one thread per CPU at
//!     once: both times and the factor between the rates. A bench line: the board cycle judges
//!     it; a multi-hart emulation shares host cores, so no QEMU lane does.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) and the board — `SELFTEST: heap steady ok`;
//!   `SELFTEST: alloc scale (threads=…)` on every lane with two or more CPUs (the line; its
//!   value is the board's).
//! RFC: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md

extern crate alloc;

use alloc::alloc::{alloc, dealloc};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::sync::atomic::{AtomicUsize, Ordering};

use nexus_sync::{thread, Mutex};

use crate::markers::{self, emit_bytes, emit_line, emit_u64};

// ——— steady ———

const THREADS: usize = 4;
const PASSES: usize = 3;
const ROUNDS: usize = 600;
/// Blocks a thread holds at most, and blocks waiting to be freed by another thread.
const LIVE: usize = 24;
const PASSED: usize = 16;
/// Request sizes of four classes (32, 128, 1024, 2048 bytes).
const SIZES: [usize; 4] = [24, 100, 700, 1500];
/// Every size class of the heap, by its largest request.
const CLASSES: [usize; 8] = [16, 32, 64, 128, 256, 512, 1024, 2048];
/// The working set's bound, per class: every thread's live blocks, the ones passed on, and what
/// each thread's magazine parks (15 a class, this thread's too) — 187 — with room for what
/// starting and joining the threads allocates.
const WORKING_SET: usize = 256;

type Block = Box<[u8]>;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize
    }
}

/// Every byte of a block is its allocator's tag until it is freed.
fn intact(block: &Block) -> bool {
    block.first().is_some_and(|&tag| block.iter().all(|&byte| byte == tag))
}

/// One thread of a pass; `true`: every block it freed — its own or another thread's — was intact.
fn churn(idx: usize, passed: &Mutex<Vec<Block>>) -> bool {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (idx as u64 + 1));
    let mut own: Vec<Block> = Vec::with_capacity(LIVE);
    let mut ok = true;
    for _ in 0..ROUNDS {
        match rng.next() % 4 {
            0 | 1 if own.len() < LIVE => {
                own.push(vec![idx as u8 + 1; SIZES[rng.next() % SIZES.len()]].into_boxed_slice());
            }
            2 if !own.is_empty() => {
                ok &= intact(&own.swap_remove(rng.next() % own.len()));
            }
            _ => {
                let mut passed = passed.lock();
                if own.len() > LIVE / 2 && passed.len() < PASSED {
                    passed.push(own.swap_remove(rng.next() % own.len()));
                } else if let Some(block) = passed.pop() {
                    drop(passed);
                    ok &= intact(&block);
                }
            }
        }
    }
    ok && own.iter().all(intact)
}

/// Brings every class to the working set's bound: `WORKING_SET` blocks allocated, then freed.
fn warm_up() -> bool {
    let mut held = [core::ptr::null_mut::<u8>(); WORKING_SET];
    for size in CLASSES {
        let Ok(layout) = Layout::from_size_align(size, 8) else {
            return false;
        };
        for slot in &mut held {
            // SAFETY: a non-zero layout.
            *slot = unsafe { alloc(layout) };
        }
        let all = held.iter().all(|block| !block.is_null());
        for &block in held.iter().filter(|block| !block.is_null()) {
            // SAFETY: allocated just above with this layout, freed once.
            unsafe { dealloc(block, layout) };
        }
        if !all {
            return false;
        }
    }
    true
}

/// One pass: `THREADS` threads churn, all joined. `true`: every block was intact.
fn pass(passed: &Arc<Mutex<Vec<Block>>>) -> bool {
    let started: Vec<_> = (0..THREADS)
        .map(|idx| {
            let passed = passed.clone();
            thread::spawn(move || churn(idx, &passed))
        })
        .collect();
    let mut ok = true;
    for handle in started {
        ok &= handle.and_then(thread::JoinHandle::join) == Ok(true);
    }
    // What nobody took is freed here: by the thread that allocated none of it.
    let left: Vec<Block> = passed.lock().drain(..).collect();
    ok && left.iter().all(intact)
}

pub(crate) fn steady_proof() {
    let passed = Arc::new(Mutex::new(Vec::with_capacity(PASSED)));
    // The first pass and the warm-up reach the working set; the passes after it are judged.
    if !(pass(&passed) && warm_up()) {
        emit_line(markers::M_SELFTEST_HEAP_STEADY_FAIL_WARM_UP);
        return;
    }
    let cursor = nexus_service_entry::os::heap_cursor().1;
    let refused = nexus_service_entry::os::free_list_stats().1;
    let mut intact = true;
    for _ in 0..PASSES {
        intact &= pass(&passed);
    }
    let moved = nexus_service_entry::os::heap_cursor().1.saturating_sub(cursor);
    let refused = nexus_service_entry::os::free_list_stats().1.saturating_sub(refused);
    emit_line(match (intact, moved, refused) {
        (true, 0, 0) => markers::M_SELFTEST_HEAP_STEADY_OK,
        (false, ..) => markers::M_SELFTEST_HEAP_STEADY_FAIL_BLOCK,
        (true, _, 0) => markers::M_SELFTEST_HEAP_STEADY_FAIL_MOVED,
        (true, ..) => markers::M_SELFTEST_HEAP_STEADY_FAIL_REFUSED,
    });
    for (label, value) in [
        (&b"selftest: heap steady (threads="[..], THREADS),
        (b" passes=", PASSES),
        (b" moved=", moved),
        (b" refused=", refused),
    ] {
        emit_bytes(label);
        emit_u64(value as u64);
    }
    emit_bytes(b")\n");
}

// ——— scale ———

/// Allocate/free pairs a thread makes in a round.
const PAIRS: usize = 20_000;
/// Blocks a thread keeps alive while it churns: a free is of the oldest.
const RING: usize = 32;
const MAX_THREADS: usize = 8;

static READY: AtomicUsize = AtomicUsize::new(0);
static GO: AtomicUsize = AtomicUsize::new(0);

fn now() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

/// `PAIRS` allocations, each freeing the one made `RING` allocations earlier.
fn pairs() -> bool {
    let mut ring = [(core::ptr::null_mut::<u8>(), 0_usize); RING];
    let mut ok = true;
    for round in 0..PAIRS + RING {
        let (old, old_size) = ring[round % RING];
        if !old.is_null() {
            // SAFETY: allocated below with this size and alignment, freed once.
            unsafe { dealloc(old, Layout::from_size_align_unchecked(old_size, 8)) };
        }
        let size = if round < PAIRS { SIZES[round % SIZES.len()] } else { 0 };
        let block = if size == 0 {
            core::ptr::null_mut()
        } else {
            // SAFETY: a non-zero size, a power-of-two alignment.
            let block = unsafe { alloc(Layout::from_size_align_unchecked(size, 8)) };
            ok &= !block.is_null();
            if !block.is_null() {
                // SAFETY: `size` bytes were just handed out.
                unsafe { core::ptr::write_volatile(block, round as u8) };
            }
            block
        };
        ring[round % RING] = (block, size);
    }
    ok
}

/// The line `SELFTEST: alloc scale (threads=N pairs=P one_us=A all_us=B x10=F)`: `F` is ten
/// times how many single-thread rates the threads reached together.
pub(crate) fn scale() {
    let threads = nexus_abi::sched::get_affinity()
        .ok()
        .zip(nexus_abi::sched::online().ok())
        .map_or(1, |(own, online)| own.intersection(online).count())
        .min(MAX_THREADS);
    if threads < 2 {
        return;
    }
    let t0 = now();
    let alone = pairs();
    let one_ns = now().saturating_sub(t0).max(1);

    READY.store(0, Ordering::Release);
    GO.store(0, Ordering::Release);
    let started: Vec<_> = (0..threads)
        .map(|_| {
            thread::spawn(|| {
                READY.fetch_add(1, Ordering::Release);
                while GO.load(Ordering::Acquire) == 0 {
                    core::hint::spin_loop();
                }
                pairs()
            })
        })
        .collect();
    let all_started = started.iter().all(Result::is_ok);
    while all_started && READY.load(Ordering::Acquire) < threads {
        let _ = nexus_abi::yield_();
    }
    let t0 = now();
    GO.store(1, Ordering::Release);
    let mut together = all_started;
    for handle in started {
        together &= handle.and_then(thread::JoinHandle::join) == Ok(true);
    }
    let all_ns = now().saturating_sub(t0).max(1);
    if !(alone && together) {
        emit_line(markers::M_SELFTEST_ALLOC_SCALE_FAIL);
        return;
    }
    for (label, value) in [
        (markers::M_SELFTEST_ALLOC_SCALE_THREADS.as_bytes(), threads as u64),
        (b" pairs=", PAIRS as u64),
        (b" one_us=", one_ns / 1_000),
        (b" all_us=", all_ns / 1_000),
        (b" x10=", (threads as u64) * one_ns * 10 / all_ns),
    ] {
        emit_bytes(label);
        emit_u64(value);
    }
    emit_bytes(b")\n");
}
