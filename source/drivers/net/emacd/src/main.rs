// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd entry point — the Ethernet MAC driver process (RFC-0105 §1, TASK-0138). The
//! host build carries the library half only; the bare-metal target runs the service loop.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/ (host); board `emacd: ready`

#![forbid(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> emacd::os_lite::Result<()> {
    emacd::os_lite::service_main_loop()
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
fn main() {
    println!("emacd: host mode - the service loop runs on the OS target only");
}
