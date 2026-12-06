// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//!
//! CONTEXT: A2 lock-ping selftest — proves the kernel's lock type (`sync::ranked`:
//!          every lock of the kernel is one) really excludes across live harts.
//!          Split out of `core/smp/mod.rs` (TASK-0306) so the SMP module holds
//!          bring-up, the online mask and rescheduling, and this holds the proof
//!          that the lock works.
//! OWNERS: @kernel
//! STATUS: Functional
//! API_STABILITY: Unstable — selftest surface
//! TEST_COVERAGE: QEMU marker ladder (`KSELFTEST: kernel lock contention bounded ok`)
//! ADR: docs/rfcs/RFC-0021-kernel-smp-v1-percpu-runqueues-ipi-contract.md

use super::{cpu_online, request_resched, secondaries_online, AtomicUsize, Ordering};

#[cfg(all(target_arch = "riscv64", target_os = "none"))]
use super::lrsc;

// ——— A2 lock-ping selftest: proves the ranked lock excludes across real harts ———

/// A leaf: the ping takes it with nothing held and takes nothing under it.
static LOCK_PING_COUNTER: crate::sync::ranked::RankedLock<usize> =
    crate::sync::ranked::RankedLock::new(crate::sync::lock_rank::Class::Leaf, 0);
static LOCK_PING_ROUNDS: AtomicUsize = AtomicUsize::new(0);
static LOCK_PING_ACKS: AtomicUsize = AtomicUsize::new(0);

/// Secondary-hart side: performs the requested lock-ping rounds exactly once.
/// Called from the secondary park loop.
pub fn lock_ping_participate(participated: &mut bool) {
    #[cfg(all(target_arch = "riscv64", target_os = "none"))]
    lrsc::participate();
    if *participated {
        return;
    }
    let rounds = LOCK_PING_ROUNDS.load(Ordering::Acquire);
    if rounds == 0 {
        return;
    }
    for _ in 0..rounds {
        let mut counter = LOCK_PING_COUNTER.lock();
        *counter += 1;
    }
    LOCK_PING_ACKS.fetch_add(1, Ordering::AcqRel);
    *participated = true;
}

/// Boot-hart side: runs a bounded two-(or more-)hart lock ping and returns
/// `(final_counter, acked_secondaries)`. Deterministic result proof: with
/// `n` acked participants the counter must be exactly `rounds * (1 + n)` —
/// a broken lock loses increments, a fake ack inflates none.
pub fn selftest_lock_ping(rounds: usize, spin_budget: usize) -> (usize, usize) {
    {
        let mut counter = LOCK_PING_COUNTER.lock();
        *counter = 0;
    }
    LOCK_PING_ACKS.store(0, Ordering::Release);
    LOCK_PING_ROUNDS.store(rounds, Ordering::Release);
    // Parked secondaries WFI; punch them out so they observe the request.
    for target in secondaries_online() {
        let _ = request_resched(target);
    }

    for _ in 0..rounds {
        let mut counter = LOCK_PING_COUNTER.lock();
        *counter += 1;
    }

    let expected_acks = cpu_online().count().saturating_sub(1);
    for _ in 0..spin_budget {
        if LOCK_PING_ACKS.load(Ordering::Acquire) >= expected_acks {
            break;
        }
        core::hint::spin_loop();
    }
    LOCK_PING_ROUNDS.store(0, Ordering::Release);

    let total = *LOCK_PING_COUNTER.lock();
    (total, LOCK_PING_ACKS.load(Ordering::Acquire))
}
