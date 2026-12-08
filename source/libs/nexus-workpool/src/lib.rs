// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_op_in_unsafe_fn)]

//! CONTEXT: nexus-workpool — THE process-wide deterministic compute pool
//! (TASK-0276 sanctioned implementation; one shared pool, never one per
//! subsystem). A worker per CPU the process may run on (asked of the kernel, never
//! named): threads of the process that sleep on a job word, their caller on a done word
//! (TASK-0366 P3) — deterministic partition → compute → canonical reduce with the
//! `workers=1 ≡ workers=N` equality contract.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: host tests (partition math, the sizing rule; `pool_tests.rs`: the equality
//!   matrix and the bounded contract on real pools of 1..16 workers); QEMU markers
//!   `SELFTEST: workpool determinism ok` / `… bounded ok` / `… sized ok`.
//! PUBLIC API: init(), run(), paint_bands() (the safe scoped band entry, TASK-0367 P2),
//!   MIN_BAND_ROWS, MAX_BANDS, workers(), workers_for(), chunk_bounds(), PoolError
//! DEPENDS_ON: nexus-sync (threads, waiting on a word), nexus-abi (the kernel's CPU answers),
//!   nexus-sched (the CPU set)
//! ADR: docs/adr/0046-deterministic-parallel-compute-workpool.md

pub mod bands;
pub mod partition;
pub mod pool;

pub use bands::{paint_bands, MAX_BANDS, MIN_BAND_ROWS};
pub use partition::chunk_bounds;
pub use pool::{init, run, workers, workers_for, JobFn, PoolError};

#[cfg(test)]
mod sizing {
    /// A worker per CPU the process may run on, among the online ones — on one CPU as on
    /// sixty-four, and one where the kernel answers nothing.
    #[test]
    fn a_pool_has_a_worker_per_cpu_its_process_may_run_on() {
        use nexus_sched::CpuSet;
        for cpus in [1usize, 2, 4, 8, 64] {
            let online = CpuSet::first(cpus);
            assert_eq!(super::workers_for(online, online), cpus);
            // The background role: every online CPU but the first — all of one.
            let background = online.without(CpuSet::first(1));
            assert_eq!(super::workers_for(background, online), (cpus - 1).max(1), "{cpus}");
        }
        // A set naming a CPU that is not online counts the online ones.
        assert_eq!(super::workers_for(CpuSet::first(8), CpuSet::first(4)), 4);
        assert_eq!(super::workers_for(CpuSet::EMPTY, CpuSet::EMPTY), 1);
    }
}
