// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: sdhostd entry point — the one owner of the SD hosts of a shared page (ADR-0114). The
//! host build carries the library half only; the bare-metal target runs the service loop.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/ (host); board `sdhostd: ready (…)`

#![forbid(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> sdhostd::os_lite::Result<()> {
    sdhostd::os_lite::service_main_loop()
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
fn main() {
    println!("sdhostd: host mode - the service loop runs on the OS target only");
}
