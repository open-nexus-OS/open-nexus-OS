// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd (RFC-0131, ADR-0110): the service that owns every time source — the RTC
//! the tree names, SNTP over the stack's UDP client — and carries time into timed through
//! `OP_SET_WALLTIME`. It never serves time. `sync` is the network-time machine (pure, host
//! tested); the OS loop carries its frames.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/sync.rs; the protocol pieces in userspace/time_sync
//! ADR: docs/adr/0110-timed-is-the-clock-time-syncd-is-every-source.md

#![forbid(unsafe_code)]
#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]

extern crate alloc;

/// The network-time machine.
pub mod rtc;
pub mod sync;

/// The OS loop: the RTC, the stack's session, settingsd's watch, timed's door.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os_lite;
/// The RTC on the OS: which one, its read, its write-back.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod os_rtc;
