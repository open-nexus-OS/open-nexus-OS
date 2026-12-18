// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fetchd (ADR-0112, RFC-0129 "Hosting on the device"): the process that owns outbound
//! HTTPS for callers without a connection of their own. One operation, `OP_GET`: the URL of a
//! pinned host in, the status, the timings and the body up to one IPC frame out. `wire` is the
//! codec, `job` the machine (pure, host tested); the OS loop carries their frames.
//! OWNERS: @networking
//! STATUS: Experimental (TASK-0194 P2)
//! API_STABILITY: Internal — wire v1 is RFC-0129's
//! TEST_COVERAGE: tests/wire.rs (codec and its rejects), tests/job.rs (the order of the gates,
//!   one answer per accepted request, a GET against a TLS 1.3 server)
//!
//! PUBLIC API:
//!   - wire: `Get`, `Reply`, `status`, `reason`, the bounds
//!   - job: `Fetcher`, `Env`, `Tls`, `GIVE_UP_NS`, `MAX_WAITING`
//!
//! SECURITY INVARIANTS: frame bounds, then `net.fetch` on the kernel's sender, then the host's
//! pin entry, then trusted time — before any stack operation. Every accepted request gets
//! exactly one answer and its socket is retired on every path. No line carries a URL, a name,
//! an address or a time value.
//! ADR: docs/adr/0112-fetchd-owns-outbound-https-for-callers-without-a-connection-of-their-own.md

#![forbid(unsafe_code)]
#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]

extern crate alloc;

pub mod job;
pub mod wire;

/// The OS loop: requests, the stack's session, the one deadline. Behind `os-lite`, so a client
/// that links this crate for the wire alone (the harness) pulls no service dependency.
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
pub mod os_lite;
#[cfg(all(nexus_env = "os", feature = "os-lite"))]
mod volume;
