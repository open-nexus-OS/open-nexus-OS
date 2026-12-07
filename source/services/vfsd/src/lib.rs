// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]
#![deny(clippy::all, missing_docs)]
#![allow(unexpected_cfgs)]
#![cfg_attr(
    all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none"),
    no_std
)]

//! CONTEXT: Userspace virtual file system dispatcher
//! OWNERS: @services-team
//! PUBLIC API: service_main_loop(), ReadyNotifier, transports
//! DEPENDS_ON: nexus_ipc, nexus_idl_runtime (capnp)
//! INVARIANTS: Separate from PackageFs; stable readiness prints
//! ADR: docs/adr/0017-service-architecture.md

#[cfg(all(feature = "os-lite", nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
extern crate alloc;

mod load_os;
mod namespace;
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
mod os_lite;
mod splice_os;
mod write_vmo_os;
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
pub use os_lite::*;

#[cfg(not(all(nexus_env = "os", feature = "os-lite")))]
mod std_server;
#[cfg(not(all(nexus_env = "os", feature = "os-lite")))]
pub use std_server::*;

mod sandbox;
pub(crate) use sandbox::*;

/// Host build schema warmer (no-op for vfsd).
#[cfg(nexus_env = "host")]
#[allow(dead_code)]
pub fn touch_schemas() {}
