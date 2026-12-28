// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]
#![cfg_attr(
    all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none"),
    no_std
)]

//! CONTEXT: BundleMgr daemon – bundle install/query/payload via Cap'n Proto IPC
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable (v1.0)
//! TEST_COVERAGE: 3 E2E tests + 11 host unit tests
//!   - E2E: install/query roundtrip, get_payload roundtrip, invalid signature rejection (`tests/e2e/bundlemgrd_roundtrip.rs`)
//!   - Unit: supply-chain allow/deny/tamper/oversize reject paths (`source/services/bundlemgrd/src/std_server.rs`)
//!
//! PUBLIC API: service_main_loop(), run_with_transport(), loopback_transport()
//! DEPENDS_ON: nexus_ipc, nexus_idl_runtime (capnp), keystored client, packagefs client
//! INVARIANTS: Separate from SAMgr/Keystore roles; stable readiness prints
//! ADR: docs/adr/0017-service-architecture.md

#[cfg(any(
    test,
    all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none")
))]
extern crate alloc;

// RFC-0086: recognize app-host senders by their execd-stamped `app:<id>`
// service name. Pure + host-tested; `os_lite` is RISC-V-only.
#[cfg(any(all(nexus_env = "os", feature = "os-lite"), test))]
mod app_sender;
// What the registry knows about one app, and the grants that follow from it. Pure + host-tested.
#[cfg(any(all(nexus_env = "os", feature = "os-lite"), test))]
mod app_info;
/// The armed-VMO table of the OS request loop (TASK-0324 P7-d); host-tested, so it exists for
/// `cargo test` and the OS build — never as dead code in a plain host build.
#[cfg(any(test, all(nexus_env = "os", feature = "os-lite")))]
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
mod os_lite;
// TASK-0321 (RFC-0089 §12.3): the verified system volume (verifier + reader).
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
mod payload_ops;
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
mod volume;
// RFC-0111 §6 (ADR-0084): the installed apps' manifest grants, published to policyd once.
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
mod grants_publish;
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
pub use os_lite::*;

#[cfg(not(all(nexus_env = "os", feature = "os-lite")))]
mod std_server;
#[cfg(not(all(nexus_env = "os", feature = "os-lite")))]
pub use std_server::*;
