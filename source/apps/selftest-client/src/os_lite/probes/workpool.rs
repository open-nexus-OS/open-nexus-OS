// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The process's compute pool on the device (ADR-0046; on two words since
//!   TASK-0366 P3) — the bounded contract (no run before init, one init), determinism (the
//!   pool's result equals the sequential reference), its size (a worker per CPU the program
//!   may run on, every one alive and woken by the run), and how a compute job scales on it
//!   (`workpool scale`, a bench line the board judges). Split out of `soaks.rs` under the
//!   selftest's size rule.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — `SELFTEST: workpool bounded ok`,
//!   `… determinism ok`, `… sized ok`; `SELFTEST: workpool scale (workers=…)` on every lane
//!   with two or more CPUs (the line; its value is the board's).
//! ADR: docs/adr/0046-deterministic-parallel-compute-workpool.md

use crate::markers::emit_line;

const WP_TOTAL: usize = 1024;
static WP_OUT: [core::sync::atomic::AtomicU32; WP_TOTAL] =
    [const { core::sync::atomic::AtomicU32::new(0) }; WP_TOTAL];

pub(crate) fn wp_transform(i: usize) -> u32 {
    (i as u32).wrapping_mul(0x9E37_79B9).rotate_left(7) ^ 0x5A5A
}

extern "C" fn wp_job(start: usize, end: usize, _ctx: *mut u8) {
    for i in start..end {
        WP_OUT[i].store(wp_transform(i), core::sync::atomic::Ordering::Relaxed);
    }
}

/// Rounds of mixing an element of the scale job costs.
const WP_SPIN: u32 = 4_000;

/// A compute job heavy enough to time: every element mixed `WP_SPIN` times.
extern "C" fn wp_spin_job(start: usize, end: usize, _ctx: *mut u8) {
    for i in start..end {
        let mut x = wp_transform(i);
        for round in 0..WP_SPIN {
            x = x.wrapping_mul(0x9E37_79B9).rotate_left(5) ^ round;
        }
        WP_OUT[i].store(x, core::sync::atomic::Ordering::Relaxed);
    }
}

/// The line `SELFTEST: workpool scale (workers=N items=I one_us=A all_us=B x10=F)`: the same
/// job on this thread alone, then on the pool; `F` is ten times the speed-up. A bench line —
/// the board cycle judges it; a multi-hart emulation shares host cores, so no QEMU lane does.
fn workpool_scale(workers: usize) {
    use crate::markers::{emit_bytes, emit_u64};
    if workers < 2 {
        return;
    }
    let now = || nexus_abi::nsec().unwrap_or(0);
    let t0 = now();
    wp_spin_job(0, WP_TOTAL, core::ptr::null_mut());
    let one_ns = now().saturating_sub(t0).max(1);
    let t0 = now();
    let ran = nexus_workpool::run(WP_TOTAL, wp_spin_job, core::ptr::null_mut(), 5_000_000_000);
    let all_ns = now().saturating_sub(t0).max(1);
    if ran.is_err() {
        emit_line(crate::markers::M_SELFTEST_WORKPOOL_SCALE_FAIL);
        return;
    }
    for (label, value) in [
        (crate::markers::M_SELFTEST_WORKPOOL_SCALE_WORKERS.as_bytes(), workers as u64),
        (b" items=", WP_TOTAL as u64),
        (b" one_us=", one_ns / 1_000),
        (b" all_us=", all_ns / 1_000),
        (b" x10=", one_ns * 10 / all_ns),
    ] {
        emit_bytes(label);
        emit_u64(value);
    }
    emit_bytes(b")\n");
}

pub(crate) fn workpool_proof() {
    use core::sync::atomic::Ordering;

    // Bounded contract first: a run before init is REJECTED. The pool sizes itself (TASK-0365
    // P2): a worker per CPU this program may run on — no caller names a number.
    let pre_run = nexus_workpool::run(1, wp_job, core::ptr::null_mut(), 1_000_000_000).is_err();
    let workers = match nexus_workpool::init() {
        Ok(workers) => workers,
        Err(err) => {
            emit_line(match err {
                nexus_workpool::PoolError::Spawn => {
                    crate::markers::M_SELFTEST_WORKPOOL_BOUNDED_FAIL_SPAWN
                }
                _ => crate::markers::M_SELFTEST_WORKPOOL_BOUNDED_FAIL_INIT,
            });
            return;
        }
    };
    let double_init = nexus_workpool::init().is_err();
    if pre_run && double_init {
        emit_line(crate::markers::M_SELFTEST_WORKPOOL_BOUNDED_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_WORKPOOL_BOUNDED_FAIL);
    }

    // Determinism: parallel result must equal the sequential reference.
    for slot in WP_OUT.iter() {
        slot.store(0, Ordering::Relaxed);
    }
    match nexus_workpool::run(WP_TOTAL, wp_job, core::ptr::null_mut(), 5_000_000_000) {
        Ok(()) => {
            let mut bad_lo = 0usize;
            let mut bad_hi = 0usize;
            for i in 0..WP_TOTAL {
                if WP_OUT[i].load(Ordering::Acquire) != wp_transform(i) {
                    if i < WP_TOTAL / 2 {
                        bad_lo += 1;
                    } else {
                        bad_hi += 1;
                    }
                }
            }
            if bad_lo == 0 && bad_hi == 0 {
                emit_line(crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_OK);
                // Sized by the machine: as many workers as CPUs this program may run on
                // (counted here from the kernel's two answers, not taken from the pool),
                // every one of them alive on its own stack and woken by the run.
                let cpus = nexus_abi::sched::get_affinity()
                    .ok()
                    .zip(nexus_abi::sched::online().ok())
                    .map_or(0, |(own, online)| own.intersection(online).count());
                let (alive, woke, _) = nexus_workpool::pool::selftest_debug();
                if workers == cpus && alive == workers && woke >= workers {
                    emit_line(crate::markers::M_SELFTEST_WORKPOOL_SIZED_OK);
                } else {
                    emit_line(crate::markers::M_SELFTEST_WORKPOOL_SIZED_FAIL);
                }
                workpool_scale(workers);
                // The numbers behind the marker (the probes' own line form).
                use crate::markers::{emit_bytes, emit_u64};
                for (label, value) in [
                    (&b"selftest: workpool (workers="[..], workers),
                    (b" cpus=", cpus),
                    (b" alive=", alive),
                    (b" woke=", woke),
                ] {
                    emit_bytes(label);
                    emit_u64(value as u64);
                }
                emit_bytes(b")\n");
            } else if bad_lo > 0 && bad_hi == 0 {
                emit_line(crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_LO_CHUNK);
            } else if bad_lo == 0 && bad_hi > 0 {
                emit_line(crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_HI_CHUNK);
            } else {
                let (alive, woke, done) = nexus_workpool::pool::selftest_debug();
                emit_line(match (alive, woke, done) {
                    (0, _, _) => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_BOTH_ALIVE_0,
                    (1, _, _) => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_BOTH_ALIVE_1,
                    (_, _, 0) => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_BOTH_DONE_0,
                    (_, _, 1) => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_BOTH_DONE_1,
                    _ => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_BOTH_ALIVE_2_DONE_2,
                });
            }
        }
        Err(_) => {
            // No worker woke for the job, none checked in, or some did and the rest did not.
            let (_, woke, done) = nexus_workpool::pool::selftest_debug();
            emit_line(match (woke, done) {
                (0, _) => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_RUN_WOKE_0,
                (_, 0) => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_RUN_WOKE_GT0_DONE_0,
                _ => crate::markers::M_SELFTEST_WORKPOOL_DETERMINISM_FAIL_RUN_WOKE_GT0_DONE_GT0,
            });
        }
    }
}
