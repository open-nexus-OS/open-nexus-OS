// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: pinched — system-internal compute broker (parallel batch work on
//! the shared nexus-workpool). INVISIBLE to app developers by design: no DSL
//! surface, no `dsl_services.capnp` entry, no app-facing route — only system
//! services and the SDK use it, and only on latency-uncritical batch paths
//! ("user is waiting", e.g. asset bakes). Frame hotpaths must never call it.
//! v1 backend = deterministic partition→map on nexus-workpool; the wire
//! protocol stays backend-agnostic so an interaction-net evaluator
//! (nexus-inet) can slot in later.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: host unit tests (broker transform); QEMU markers
//!   `SELFTEST: pinched determinism ok` / `SELFTEST: pinched bounded ok`.
//! PUBLIC API: service_main_loop(), ReadyNotifier, protocol, broker
//! DEPENDS_ON: nexus-workpool, nexus-ipc, nexus-abi
//! ADR: docs/adr/0045-pinched-compute-broker-and-backends.md

#![forbid(unsafe_code)]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod os_lite;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod os_lite_inet;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
pub use os_lite::*;

pub mod backend;
pub mod broker;
pub mod dispatch;
pub mod proof;
pub mod protocol;
pub mod sys;

/// Upper bound on job elements (bounded-everything: oversized jobs are
/// REJECTED via the completion header, never queued or truncated). 16 Ki
/// u32 elements = 64 KiB payload — sized to the service's static job buffer.
pub const MAX_JOB_ELEMS: usize = 16384;

/// Maximum SVG raster target edge (bounds the per-worker row buffer).
pub const MAX_SVG_JOB_DIM: usize = 256;

/// Maximum SVG source bytes accepted per job.
pub const MAX_SVG_BYTES: usize = 16384;

/// Maximum interaction-net tree depth (bounds the arena: depth 10 = 1024
/// leaves + 1023 adds, comfortably inside [`INET_ARENA_NODES`]).
pub const MAX_INET_DEPTH: usize = 10;

/// Bounded node arena for the service's interaction net.
pub const INET_ARENA_NODES: usize = 4096;
