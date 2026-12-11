#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]
// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: DSoftBus daemon entrypoint (os-lite): one session path (QUIC-v2 over UDP,
//! RFC-0128) on ONE service loop (`os::bus_loop`). There is no mode switch and no hold: the
//! same daemon runs on every profile — without a peer it announces and serves its local API.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: host tests under `tests/` (pure parts); QEMU markers (os2vm ladder)
//!
//! SECURITY INVARIANTS:
//! - No capability crosses the bus: streams carry bounded request/answer bytes only.
//! - A remote stream is served only after the session authenticated AND policyd allowed that
//!   stream's right for that remote principal (ADR-0107); refusals are explicit (`RST{reason}`).
//! - No secrets (keys/session material) are logged.
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
extern crate alloc;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod os;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> core::result::Result<(), ()> {
    // Boot determinism (soft-real-time start): dsoftbusd is BACKGROUND — Idle QoS, after the
    // display/input critical path.
    let _ = nexus_abi::task_qos_set_self(nexus_abi::QosClass::Idle);
    os::bus_loop::run()
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
fn main() -> ! {
    dsoftbus::run();
    loop {
        core::hint::spin_loop();
    }
}
