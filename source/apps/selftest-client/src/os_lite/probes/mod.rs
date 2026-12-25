// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Aggregator for focused proof primitives — small, behavior-only
//!   helpers consumed by the orchestrating phases (`phases::*`). Each probe
//!   returns a `Result` and emits no markers itself; the calling phase owns
//!   the marker ladder.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Indirect via QEMU marker ladder (just test-os).
//!
//! Submodules:
//!   * `rng`           — kernel RNG entropy probe (TASK-0006).
//!   * `device_key`    — keystored device-key public-export + private-export reject.
//!   * `elf`           — header sanity probe over the embedded `HELLO_ELF` payload.
//!   * `core_service`  — generic "is this core service answering?" probe (logd evidence).
//!   * `ipc_kernel`    — kernel-IPC plumbing / security / soak probes (RFC-0005).
//!   * `pinched`       — compute-broker job round-trip (SMP track Phase D).
//!   * `soaks`         — ADR-0048 standing integrity detectors (exec phase).
//!   * `unitsoak`      — a thread's floating-point and vector registers are its own
//!     (RFC-0119; `fpsoak` and `vsoak` are its two register sets); owns its markers.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

pub(crate) mod blkgate;
pub(crate) mod core_service;
pub(crate) mod device_key;
pub(crate) mod elf;
pub(crate) mod fault_scale;
mod fpsoak;
pub(crate) mod heap_threads;
pub(crate) mod ipc_kernel;
pub(crate) mod nxra;
pub(crate) mod otafallback;
pub(crate) mod otaflip;
pub(crate) mod paintkernels;
pub(crate) mod pinched;
pub(crate) mod pinched_jobs;
pub(crate) mod pinched_pictures;
pub(crate) mod pinched_restart;
pub(crate) mod pinched_session;
pub(crate) mod reset;
pub(crate) mod rng;
pub(crate) mod sched_applied;
pub(crate) mod soaks;
pub(crate) mod soc;
pub(crate) mod thread_lib;
pub(crate) mod thread_life;
pub(crate) mod unitsoak;
mod vsoak;
pub(crate) mod wlan_restart;
pub(crate) mod word_wait;
pub(crate) mod workpool;
