// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `i2cd` — the one owner of every enabled I2C controller in the tree (RFC-0130). A
//! client names a device by its tree path; i2cd resolves it (the controller is the node's
//! parent, the address its `reg`), checks the caller's `i2c.<class>` with policyd before the
//! first bus cycle, refuses every write to a `read-only` node, and runs the transfer on the
//! bus's interrupt-driven machine. One loop, one machine per bus, no handler waits.
//!
//! `controller` (registers and the transfer machine), `device` (resolution and the order of
//! the checks), `engine` (one bus's queue and its one deadline) and `buses` (which bus an
//! event belongs to: by the device's parent controller, by the interrupt frame's line, the
//! earliest deadline) are pure and host-tested; `os_lite` binds them to the windows, the
//! lines, policyd, socd and the loop.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2; every enabled controller since TASK-0299 P2)
//! API_STABILITY: Internal (the wire is `nexus_wire::i2c`, RFC-0130)
//! TEST_COVERAGE: tests/host.rs (controller and engine against a model of the fact sheet,
//!   device rejects, two buses on one notify endpoint)
//! RFC: docs/rfcs/RFC-0130-one-owner-of-the-i2c-buses-devices-named-by-tree-path.md

#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]
#![forbid(unsafe_code)]

pub mod buses;
pub mod controller;
pub mod device;
pub mod engine;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os_lite;
