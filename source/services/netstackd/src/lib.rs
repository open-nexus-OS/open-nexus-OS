// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: netstackd — the network stack service (RFC-0105 §2, ADR-0106). It serves socket
//! contract v2 on its request endpoint (sessions, sockets as shared objects, events) over the
//! engine in `nexus-net-os`, and takes the network card from its driver process by `ATTACH`
//! (RFC-0105 §1). It holds no device capability, runs no periodic timer and never yields: one
//! `ServiceLoop` that sleeps until a request, the device's notify or the one protocol deadline.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/` — `sessions`, `sockets`, `policy`, `attach` (host, 31 tests,
//!   against a recording kernel seam); QEMU through the network lanes
//! ADR: docs/adr/0106-the-network-driver-and-the-sockets-share-memory-with-the-stack-never-a-capability-to-each-other.md

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod os;

pub use os::address::{Admin, IfaceState};
pub use os::control::{Incoming, Moved, Outcome, Reply};
pub use os::ifaces::{CABLE, RADIO};
pub use os::state::{Cap, Counters, Handed, SockHandle, Stack, Sys};
pub use os::turn::drained;
