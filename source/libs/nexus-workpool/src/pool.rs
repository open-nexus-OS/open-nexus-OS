// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: THE process-wide compute pool (TASK-0276: one shared pool, never
//! a pool per subsystem) — a worker per CPU the process may run on (TASK-0365 P2: the
//! set its role was given, asked of the kernel; no program names a CPU or a count of
//! them), deterministic partition → compute → canonical reduce.
//!
//! TWO WORDS coordinate it (TASK-0366 P3, RFC-0124 §3) — words of the process's own memory,
//! waited on through the kernel only when there is something to wait for:
//!   * the JOB word is the sequence number of the job posted last. A worker sleeps on it
//!     while it names the job the worker ran last; a post moves it and wakes them all.
//!   * the DONE word counts the workers that checked in for the current job. The caller
//!     sleeps on it; the last worker to check in wakes it.
//!
//! No capability, no kernel object and no per-pool setup that can fail besides starting the
//! threads; the same code runs on the device and on the host (`nexus_sync::word`,
//! `nexus_sync::thread`), so the host tests run the pool the device runs.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers (workpool determinism/bounded/sized ok); partition
//!   math, the sizing rule + the workers=1≡N equality matrix on REAL pools of 1..16 workers
//!   are host-tested in this crate (`pool_tests.rs`).
//! INVARIANTS:
//!   - Workers are threads of the process (ADR-0105): compute-only is the pool's contract
//!     with its jobs, not a wall the kernel puts up.
//!   - A worker is placed by the kernel inside the set it inherits from its process
//!     (a woken thread runs where it runs soonest); it pins itself nowhere and binds no
//!     reservation — it runs in the fair class (RFC-0120: a reservation fixes its holder).
//!   - A worker's stack is the kernel's (RFC-0124 §4): committed on first touch, a guard
//!     page below it — an overflow is a fault that ends the process, never a silent write.
//!   - Exactly one job in flight (`run` is synchronous; a scoped job from
//!     `submit` is joined by `join_scoped` before its caller returns); a
//!     concurrent submit is REJECTED, never queued unbounded (TASK-0276 backpressure).
//!   - A job is posted only once every worker checked in for the one before, so a worker
//!     runs each job exactly once; a `run` whose deadline passed poisons the pool instead.
//!   - A scoped job (`bands.rs`) is joined without a deadline: the caller returns only
//!     after every worker checked in.
//!   - Workers sleep in the kernel between jobs (no spinning).
//!   - Determinism: chunk boundaries are pure (partition.rs); the caller's
//!     worker fn must write only its chunk's outputs; reduce = reading the
//!     outputs in index order after `run` returns.
//!
//! ADR: docs/adr/0046-deterministic-parallel-compute-workpool.md

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use nexus_sched::CpuSet;
use nexus_sync::thread::{self, JoinHandle};
use nexus_sync::word::{self, Woke};

use crate::partition::chunk_bounds;

/// How many workers a process has: one per CPU it may run on — the set its role was given,
/// among the online ones — and one where the kernel answers nothing.
#[must_use]
pub const fn workers_for(may_run_on: CpuSet, online: CpuSet) -> usize {
    let cpus = may_run_on.intersection(online).count();
    if cpus == 0 {
        1
    } else {
        cpus
    }
}

// 64 KiB per worker: real workloads (SVG rasterization) overflowed 32 KiB. The kernel makes
// the stack (RFC-0124 §4): its pages cost memory where they are touched, and a guard page lies
// below it — a worker that runs through its stack's floor faults there, the fault line names
// the worker, and the process ends. Nothing is written into a neighbour.
const WORKER_STACK_BYTES: usize = 64 * 1024;

/// Job function contract: process items `[start, end)`; `ctx` is the raw
/// caller context (typically a pointer to input/output arrays). MUST only
/// write outputs belonging to its own chunk (determinism + no data races).
pub type JobFn = extern "C" fn(start: usize, end: usize, ctx: *mut u8);

/// Pool errors — every rejection is explicit and bounded.
#[must_use = "workpool outcomes must be handled"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolError {
    /// `init` was already called (the pool is a process singleton).
    AlreadyInitialized,
    /// `run` before `init`.
    NotReady,
    /// A job is already in flight (bounded depth-1 submission; retry later).
    Busy,
    /// A previous run timed out with workers still executing, or a worker could not be
    /// started: worker state is unknown, so the pool refuses all further jobs (callers use
    /// their inline fallback). Fail-closed — never hand a new job to workers that
    /// may still be writing the old one.
    Poisoned,
    /// A worker thread could not be started during init (its stack, its record).
    Spawn,
    /// The job did not complete within the deadline (fail loud, never hang).
    Timeout,
}

const STATE_UNINIT: usize = 0;
const STATE_INIT_IN_PROGRESS: usize = 1;
const STATE_READY: usize = 2;
const STATE_RUNNING: usize = 3;
const STATE_POISONED: usize = 4;

/// A pool: its state, the job in flight and the two words. All atomics — workers (threads of
/// the process) read it directly, no lock on any path.
pub(crate) struct Pool {
    state: AtomicUsize,
    workers: AtomicUsize,
    /// The job in flight (valid from its post until every worker checked in). `job_fn` is a
    /// [`JobFn`], or 0: the workers end.
    job_fn: AtomicUsize,
    job_ctx: AtomicUsize,
    job_total: AtomicUsize,
    /// The JOB word: the sequence number of the job posted last.
    job: AtomicU32,
    /// The DONE word: workers that checked in for the job in flight.
    done: AtomicU32,
    /// Diagnostics: workers that reached their loop, and jobs they woke for.
    alive: AtomicUsize,
    woke: AtomicUsize,
}

/// THE process's pool.
static POOL: Pool = Pool::new();

impl Pool {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicUsize::new(STATE_UNINIT),
            workers: AtomicUsize::new(0),
            job_fn: AtomicUsize::new(0),
            job_ctx: AtomicUsize::new(0),
            job_total: AtomicUsize::new(0),
            job: AtomicU32::new(0),
            done: AtomicU32::new(0),
            alive: AtomicUsize::new(0),
            woke: AtomicUsize::new(0),
        }
    }

    /// A worker's life: sleep on the job word until it moves, run this worker's chunk of the
    /// job, check in — the last one wakes the caller.
    fn work(&self, idx: usize) {
        self.alive.fetch_add(1, Ordering::AcqRel);
        let mut ran = 0_u32;
        loop {
            loop {
                let posted = self.job.load(Ordering::Acquire);
                if posted != ran {
                    ran = posted;
                    break;
                }
                // The check and the sleep are one step in the kernel: a post between the
                // load above and this wait returns at once.
                let _ = word::wait(&self.job, ran, 0);
            }
            self.woke.fetch_add(1, Ordering::AcqRel);
            let job_fn = self.job_fn.load(Ordering::Acquire);
            let workers = self.workers.load(Ordering::Acquire);
            if job_fn != 0 {
                // SAFETY: a non-zero `job_fn` is a `JobFn` `post` stored before it moved the
                // job word; the Acquire load of the word above orders this read after it.
                let f = unsafe { core::mem::transmute::<usize, JobFn>(job_fn) };
                let ctx = self.job_ctx.load(Ordering::Acquire) as *mut u8;
                let total = self.job_total.load(Ordering::Acquire);
                let (start, end) = chunk_bounds(total, workers, idx);
                f(start, end, ctx);
            }
            // AcqRel: the caller's Acquire load of the full count orders this worker's
            // writes before the caller's next step.
            if self.done.fetch_add(1, Ordering::AcqRel) as usize + 1 == workers {
                word::wake(&self.done, 1);
            }
            if job_fn == 0 {
                return;
            }
        }
    }

    /// Starts `workers` workers; `keep` is handed each one's thread. Once per pool.
    pub(crate) fn start(
        &'static self,
        workers: usize,
        mut keep: impl FnMut(JoinHandle<()>),
    ) -> Result<usize, PoolError> {
        if self
            .state
            .compare_exchange(
                STATE_UNINIT,
                STATE_INIT_IN_PROGRESS,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(PoolError::AlreadyInitialized);
        }
        self.workers.store(workers, Ordering::Release);
        for idx in 0..workers {
            match thread::spawn_with_stack(WORKER_STACK_BYTES, move || self.work(idx)) {
                Ok(worker) => keep(worker),
                Err(_) => {
                    // Fail closed, for good: the workers already started sleep on this
                    // pool's job word, so it must never be posted to with a second crew.
                    self.state.store(STATE_POISONED, Ordering::Release);
                    return Err(PoolError::Spawn);
                }
            }
        }
        self.state.store(STATE_READY, Ordering::Release);
        Ok(workers)
    }

    fn workers(&self) -> usize {
        match self.state.load(Ordering::Acquire) {
            STATE_UNINIT | STATE_INIT_IN_PROGRESS => 0,
            _ => self.workers.load(Ordering::Acquire),
        }
    }

    /// Takes the pool for one job (`READY → RUNNING`), or says why not — nothing changes then.
    fn take(&self) -> Result<(), PoolError> {
        if self
            .state
            .compare_exchange(STATE_READY, STATE_RUNNING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return match self.state.load(Ordering::Acquire) {
                STATE_RUNNING => Err(PoolError::Busy),
                STATE_POISONED => Err(PoolError::Poisoned),
                _ => Err(PoolError::NotReady),
            };
        }
        Ok(())
    }

    /// Hands the taken pool a job: moves the job word and wakes the workers. It cannot fail —
    /// a wake of a word has nothing to refuse.
    fn post(&self, total: usize, job_fn: usize, ctx: *mut u8) {
        self.job_fn.store(job_fn, Ordering::Release);
        self.job_ctx.store(ctx as usize, Ordering::Release);
        self.job_total.store(total, Ordering::Release);
        // Every worker checked in for the job before (the pool was READY), so none touches
        // the count until it sees the word move.
        self.done.store(0, Ordering::Release);
        self.job.fetch_add(1, Ordering::AcqRel);
        word::wake(&self.job, usize::MAX);
    }

    /// Sleeps on the done word until every worker checked in, or until `deadline_ns` (a time
    /// of `word::now_ns`; 0: none) passed. `true`: all checked in — none touches the job again.
    fn join(&self, deadline_ns: u64) -> bool {
        let workers = self.workers.load(Ordering::Acquire);
        loop {
            let done = self.done.load(Ordering::Acquire);
            if done as usize >= workers {
                return true;
            }
            if word::wait(&self.done, done, deadline_ns) == Woke::TimedOut {
                return self.done.load(Ordering::Acquire) as usize >= workers;
            }
        }
    }

    pub(crate) fn submit(&self, total: usize, f: JobFn, ctx: *mut u8) -> Result<usize, PoolError> {
        self.take()?;
        self.post(total, f as usize, ctx);
        Ok(self.workers.load(Ordering::Acquire))
    }

    pub(crate) fn join_scoped(&self) {
        let _all = self.join(0);
        self.state.store(STATE_READY, Ordering::Release);
    }

    pub(crate) fn run(
        &self,
        total: usize,
        f: JobFn,
        ctx: *mut u8,
        deadline_ns: u64,
    ) -> Result<(), PoolError> {
        self.take()?;
        self.post(total, f as usize, ctx);
        let deadline = match deadline_ns {
            0 => 0,
            span => word::now_ns().saturating_add(span),
        };
        if self.join(deadline) {
            self.state.store(STATE_READY, Ordering::Release);
            return Ok(());
        }
        // Workers may still be executing the job — handing out a new one would interleave
        // writes. Poison the pool: every caller falls back to its inline path from here on.
        // Returned as `Timeout` (not `Poisoned`): THIS call's job DID start, so the caller
        // must NOT re-run the same work inline (double-reduction hazard); `Poisoned` is what
        // LATER calls see, before any work started — safe to fall back.
        self.state.store(STATE_POISONED, Ordering::Release);
        Err(PoolError::Timeout)
    }

    fn debug(&self) -> (usize, usize, u64) {
        (
            self.alive.load(Ordering::Acquire),
            self.woke.load(Ordering::Acquire),
            u64::from(self.done.load(Ordering::Acquire)),
        )
    }

    /// Ends the workers of a started pool (the tests' pools; the process's pool lives as long
    /// as its process): once the job in flight — a timed-out run's — is over, a job without a
    /// function is their last. The pool takes no job after.
    #[cfg(test)]
    pub(crate) fn shut_down(&self) {
        if self.job.load(Ordering::Acquire) != 0 {
            let _all = self.join(0);
        }
        self.state.store(STATE_RUNNING, Ordering::Release);
        self.post(0, 0, core::ptr::null_mut());
        let _all = self.join(0);
        self.state.store(STATE_POISONED, Ordering::Release);
    }
}

/// Diagnostics for proofs: (workers that reached their loop, jobs they woke for, workers that
/// checked in for the last job).
pub fn selftest_debug() -> (usize, usize, u64) {
    POOL.debug()
}

/// The pool's workers: as many as CPUs the process may run on; 0 before [`init`].
#[must_use]
pub fn workers() -> usize {
    POOL.workers()
}

/// Initializes THE process pool: a compute thread per CPU the process may run on
/// ([`workers_for`] of its own set and the online one — the caller names no number).
/// Returns how many. Call once; further calls are rejected.
pub fn init() -> Result<usize, PoolError> {
    // The kernel's two answers; a host build has no kernel to ask and gets the one worker.
    #[cfg(nexus_env = "os")]
    let (own, online) = {
        let online = nexus_abi::sched::online().unwrap_or(CpuSet::EMPTY);
        (nexus_abi::sched::get_affinity().unwrap_or(online), online)
    };
    #[cfg(not(nexus_env = "os"))]
    let (own, online) = (CpuSet::EMPTY, CpuSet::EMPTY);
    // The workers live as long as the process: nobody joins them.
    POOL.start(workers_for(own, online), drop)
}

/// Starts a scoped job (the band entry, `bands.rs`): takes the pool and wakes the workers.
/// Returns how many there are. `Err`: nothing was published — no worker will touch `ctx`.
/// The caller MUST [`join_scoped`] before `ctx` goes away.
pub(crate) fn submit(total: usize, f: JobFn, ctx: *mut u8) -> Result<usize, PoolError> {
    POOL.submit(total, f, ctx)
}

/// Joins the scoped job WITHOUT a deadline (ADR-0046: a scoped entry joins before it
/// returns): returns only once every worker has checked in — none will touch the job again, and
/// the Acquire load of the check-ins orders their writes before the caller's next step (a cache
/// clean among them).
pub(crate) fn join_scoped() {
    POOL.join_scoped();
}

/// Runs one job synchronously: splits `[0, total)` into the pool's fixed
/// deterministic chunks, lets every worker process its chunk, returns when
/// all are done (or fails loudly after `deadline_ns`, never hangs). The
/// canonical reduce is the caller reading its outputs in index order after
/// this returns.
pub fn run(total: usize, f: JobFn, ctx: *mut u8, deadline_ns: u64) -> Result<(), PoolError> {
    POOL.run(total, f, ctx, deadline_ns)
}

#[cfg(test)]
#[path = "pool_tests.rs"]
mod tests;
