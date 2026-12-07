// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the compute broker's worker process (RFC-0122 §5, ADR-0074) — where untrusted
//! input is parsed. One process per client, made by the broker from this sealed image. Its
//! capability table is what the broker grants and nothing else: a fence to wait on, SEND to
//! the broker's done endpoint, the control object, and for the length of one job that job's
//! object and its input. It reaches no service, no file and no device, so a parser bug is
//! worth one client's own picture. `jobs` is what it computes (pure, host-tested); `os` is
//! its loop.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/jobs.rs; QEMU markers `SELFTEST: pinched isolation ok`,
//!   `SELFTEST: picture decode ok` / `picture reject ok`
//! PUBLIC API: run(), jobs
//! ADR: docs/adr/0074-untrusted-input-is-parsed-in-a-worker-process-of-its-client-s-own.md

#![deny(unsafe_code)]
#![cfg_attr(not(feature = "std"), no_std)]

pub mod jobs;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod map;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod os;
#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod probe;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
pub use os::run;
