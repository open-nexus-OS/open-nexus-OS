// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the pool under real threads on the host — the code the device runs, its workers
//! sleeping on the job word and its caller on the done word through the host's waiter table
//! (`nexus_sync::word`). TASK-0276's proof (`workers=1 ≡ workers=N`) on REAL pools of every
//! size a test machine carries, and the bounded contract.

use std::boxed::Box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::vec::Vec;

use super::*;

/// A started pool of its own, shut down and joined when dropped.
struct Crew {
    pool: &'static Pool,
    threads: Vec<JoinHandle<()>>,
}

impl Crew {
    fn of(workers: usize) -> Self {
        let pool: &'static Pool = Box::leak(Box::new(Pool::new()));
        let mut threads = Vec::new();
        assert_eq!(pool.start(workers, |worker| threads.push(worker)), Ok(workers));
        Self { pool, threads }
    }
}

impl Drop for Crew {
    fn drop(&mut self) {
        self.pool.shut_down();
        for worker in self.threads.drain(..) {
            worker.join().expect("a worker ended");
        }
        // SAFETY: leaked in `of`; every thread that borrowed it is joined.
        drop(unsafe { Box::from_raw(core::ptr::from_ref(self.pool).cast_mut()) });
    }
}

fn transform(i: usize) -> u64 {
    (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(13) ^ 0xA5A5
}

type Out = Vec<AtomicU64>;

fn out(total: usize) -> Out {
    (0..total).map(|_| AtomicU64::new(0)).collect()
}

fn ctx(out: &Out) -> *mut u8 {
    core::ptr::from_ref(out).cast_mut().cast()
}

/// The job's context: the `Out` of the run in flight.
fn out_of<'a>(ctx: *mut u8) -> &'a Out {
    // SAFETY: every job here is run with `ctx(&out)` of an `Out` that outlives the run.
    unsafe { &*ctx.cast_const().cast::<Out>() }
}

extern "C" fn fill(start: usize, end: usize, ctx: *mut u8) {
    for (i, slot) in out_of(ctx).iter().enumerate().take(end).skip(start) {
        slot.store(transform(i), Ordering::Relaxed);
    }
}

extern "C" fn count(start: usize, end: usize, ctx: *mut u8) {
    for slot in &out_of(ctx)[start..end] {
        slot.fetch_add(1, Ordering::Relaxed);
    }
}

extern "C" fn slow(_start: usize, _end: usize, _ctx: *mut u8) {
    std::thread::sleep(std::time::Duration::from_millis(60));
}

fn values(out: &Out) -> Vec<u64> {
    out.iter().map(|slot| slot.load(Ordering::Relaxed)).collect()
}

/// TASK-0276's proof on real pools: for a pure per-element job the result is the same for
/// every worker count.
#[test]
fn every_worker_count_a_machine_can_give_produces_identical_results() {
    for workers in [1_usize, 2, 3, 4, 5, 6, 7, 8, 16] {
        let crew = Crew::of(workers);
        for total in [1_usize, 7, 64, 1000] {
            let reference: Vec<u64> = (0..total).map(transform).collect();
            let out = out(total);
            assert_eq!(crew.pool.run(total, fill, ctx(&out), 0), Ok(()));
            assert_eq!(values(&out), reference, "total={total} workers={workers}");
        }
    }
}

/// Job after job on one pool: every worker runs each exactly once — an element counted twice
/// or not at all would be a worker that woke for a job twice or slept through one.
#[test]
fn every_job_is_run_once_by_every_worker() {
    const JOBS: u64 = 300;
    let crew = Crew::of(4);
    let out = out(64);
    for _ in 0..JOBS {
        assert_eq!(crew.pool.run(out.len(), count, ctx(&out), 0), Ok(()));
    }
    assert!(values(&out).iter().all(|&n| n == JOBS));
    let (alive, woke, done) = crew.pool.debug();
    assert_eq!((alive, woke, done), (4, 4 * JOBS as usize, 4));
}

/// The bounded contract: no job before the start, one start, one job at a time.
#[test]
fn test_reject_a_job_the_pool_cannot_take() {
    let idle: &'static Pool = Box::leak(Box::new(Pool::new()));
    let out = out(8);
    assert_eq!(idle.run(8, fill, ctx(&out), 0), Err(PoolError::NotReady));
    assert_eq!(idle.workers(), 0);

    let crew = Crew::of(2);
    assert_eq!(crew.pool.start(2, drop), Err(PoolError::AlreadyInitialized));
    assert_eq!(crew.pool.workers(), 2);
    // A scoped job in flight: a second submit and a run are refused, nothing queued.
    assert_eq!(crew.pool.submit(8, slow, ctx(&out)), Ok(2));
    assert_eq!(crew.pool.submit(8, fill, ctx(&out)), Err(PoolError::Busy));
    assert_eq!(crew.pool.run(8, fill, ctx(&out), 0), Err(PoolError::Busy));
    crew.pool.join_scoped();
    assert!(values(&out).iter().all(|&n| n == 0), "a refused job ran");
    assert_eq!(crew.pool.run(8, fill, ctx(&out), 0), Ok(()));
}

/// A run whose deadline passes says so and poisons the pool: its workers may still write, so
/// no later job is handed to them.
#[test]
fn test_reject_jobs_after_a_run_missed_its_deadline() {
    let crew = Crew::of(2);
    let out = out(8);
    assert_eq!(crew.pool.run(8, slow, ctx(&out), 1_000_000), Err(PoolError::Timeout));
    assert_eq!(crew.pool.run(8, fill, ctx(&out), 0), Err(PoolError::Poisoned));
    assert_eq!(crew.pool.submit(8, fill, ctx(&out)), Err(PoolError::Poisoned));
    assert!(values(&out).iter().all(|&n| n == 0));
}
