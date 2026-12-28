// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Keystored service – anchor key loading and signature verification
//! OWNERS: @runtime
//! STATUS: Functional (host backend; os-lite shim)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Unit tests (host + os-lite, including nonce-decoder hardening) + E2E test (tests/e2e/host_roundtrip.rs)
//! ADR: docs/adr/0017-service-architecture.md

#![forbid(unsafe_code)]
#![cfg_attr(
    all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none"),
    no_std
)]

#[cfg(any(test, all(feature = "os-lite", nexus_env = "os")))]
extern crate alloc;

/// Wire protocol constants + encoding/decoding (host + OS).
pub mod protocol;

/// statefs record codecs (Integrity envelopes, TASK-0025) — cfg-free so the
/// host suite proves the same bytes the OS path writes.
#[cfg(any(feature = "std", feature = "os-lite"))]
pub mod state_record;

/// What an answer of the state store means for keystored's key-value side and its device key
/// (RFC-0139: no fallback to memory) — pure, the OS half fills its `Backend`.
#[cfg(any(feature = "std", feature = "os-lite"))]
pub mod store;

/// The vault's core (RFC-0138): seal, record, the item operations, the login password and
/// what it opens — pure, the OS half fills its `Host`, `Shelf` and `UserShelf`.
#[cfg(any(feature = "std", feature = "os-lite"))]
pub mod vault;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod device_key_os;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod os_stub;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod policy_os;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod shim_os;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod store_os;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod vault_os;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod vault_shelf_os;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
pub use os_stub::*;

// full_impl requires idl-capnp and only builds on host targets
#[cfg(all(
    feature = "idl-capnp",
    not(all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none"))
))]
mod full_impl;

#[cfg(all(
    feature = "idl-capnp",
    not(all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none"))
))]
pub use full_impl::*;
