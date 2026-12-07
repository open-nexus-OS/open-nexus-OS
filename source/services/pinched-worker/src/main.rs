// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: entry of the compute broker's worker process (RFC-0122 §5, ADR-0074).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/jobs.rs (the jobs); QEMU markers `SELFTEST: pinched isolation ok`,
//!   `SELFTEST: picture decode ok`

#![forbid(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> Result<(), &'static str> {
    // The loop ends only by a disagreement with the broker; which one is said on the console
    // (the broker hears of the death itself and answers the job as lost).
    pinched_worker::run().inspect_err(|reason| {
        let _ = nexus_abi::debug_write(b"pinched-worker: end (");
        let _ = nexus_abi::debug_write(reason.as_bytes());
        let _ = nexus_abi::debug_println(")");
    })
}

#[cfg(nexus_env = "host")]
fn main() {
    println!("pinched-worker: host mode - the worker runs on the OS (its jobs are host-tested)");
}
