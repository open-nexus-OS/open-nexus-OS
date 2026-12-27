// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: wlansimd entry point: the simulated radio's process (RFC-0136). The bare-metal target
//! runs the service loop; host builds carry the library half only.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/card.rs (host); QEMU `wlansimd: ready`, `SELFTEST: wlan sim join ok`

#![forbid(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> wlansimd::os::Result<()> {
    wlansimd::os::service_main_loop()
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
fn main() {
    println!("wlansimd: host mode - the service loop runs on the OS target only");
}
