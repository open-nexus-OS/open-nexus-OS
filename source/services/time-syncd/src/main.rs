// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd entrypoint (RFC-0131, ADR-0110): the OS service that owns every time
//! source and carries time into timed. On the host there is nothing to run (the machine and
//! the protocol are host-tested).
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/sync.rs; userspace/time_sync tests; QEMU `time-syncd: ready`
//! ADR: docs/adr/0110-timed-is-the-clock-time-syncd-is-every-source.md

#![forbid(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> time_syncd::os_lite::Result<()> {
    time_syncd::os_lite::service_main_loop()
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
fn main() {
    println!("time-syncd: host mode - the service loop runs on the OS target only");
}
