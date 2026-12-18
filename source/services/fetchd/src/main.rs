// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fetchd entrypoint (ADR-0112, RFC-0129): the OS service that performs an HTTPS GET
//! for a caller holding `net.fetch`. On the host there is nothing to run (the wire and the job
//! machine are host-tested).
//! OWNERS: @networking
//! STATUS: Experimental (TASK-0194 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/wire.rs, tests/job.rs; QEMU `fetchd: ready`
//! ADR: docs/adr/0112-fetchd-owns-outbound-https-for-callers-without-a-connection-of-their-own.md

#![forbid(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", feature = "os-lite"), no_std, no_main)]

#[cfg(all(nexus_env = "os", feature = "os-lite"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", feature = "os-lite"))]
fn os_entry() -> fetchd::os_lite::Result<()> {
    fetchd::os_lite::service_main_loop()
}

#[cfg(not(all(nexus_env = "os", feature = "os-lite")))]
fn main() {
    println!("fetchd: host mode - the service loop runs on the OS target only");
}
