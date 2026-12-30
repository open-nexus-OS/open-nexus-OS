// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: netstackd's modules (RFC-0105 §2, Decision 3 of the network package): the state
//! and the kernel seam (`state`), the control plane (`control`), the policy seam (`authz`), the
//! turn and its park decision (`turn`), the session event ring (`events`), the address profile
//! (`address`), the UART lines (`observability`), what a session's sockets may hold together
//! (`budget`). All of it builds and is tested on the host; only `entry` (the service loop's
//! declaration and the kernel half of the seam) is OS-only.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/` (host); QEMU through the network lanes
//! ADR: docs/adr/0106-the-network-driver-and-the-sockets-share-memory-with-the-stack-never-a-capability-to-each-other.md

pub mod address;
pub(crate) mod authz;
pub mod budget;
pub mod control;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none", feature = "os-lite"))]
pub mod entry;
pub(crate) mod events;
pub mod ifaces;
mod level;
pub mod observability;
pub mod state;
pub mod turn;
