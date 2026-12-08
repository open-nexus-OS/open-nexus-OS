// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Embedded demo payload for process lifecycle testing
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: No tests
//! ADR: docs/adr/0007-executable-payloads-architecture.md

#![no_std]
#![forbid(unsafe_code)]

/// Prebuilt ELF payload for the `demo.exit0` bundle.
pub const DEMO_EXIT0_ELF: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-exit0.elf"));

/// Prebuilt ELF payload for a deterministic non-zero exit (code 42).
pub const DEMO_EXIT42_ELF: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-exit42.elf"));

/// Prebuilt ELF payload for minidump-path crash proof (code 42).
pub const DEMO_MINIDUMP_ELF: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-minidump.elf"));

/// Prebuilt ELF payload that dereferences VA 0 after printing its marker —
/// the deterministic `ExitReason::Fault` proof child (TASK-0049 / ADR-0056).
pub const DEMO_FAULT_ELF: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-fault.elf"));

/// Prebuilt ELF payload that runs `cbo.clean` without a device capability — the kernel refuses
/// it as an illegal instruction (TASK-0333 6c-1a, ADR-0079).
pub const DEMO_CACHE_ELF: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-cache.elf"));

/// Prebuilt ELF payload that creates a VMO, maps and touches it and exits holding it —
/// the memory a task leaves behind at exit (TASK-0333 6a, RFC-0100 §1).
pub const DEMO_VMO_HOLDER_ELF: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/demo-vmo-holder.elf"));

/// Prebuilt ELF payload of the exit storm (TASK-0330 P10): its leader starts two threads —
/// one yields for ever, one exits after three yields — and exits 0 under them.
pub const DEMO_STORM_EXIT_ELF: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/demo-storm-exit.elf"));

/// The same process with a leader that yields for ever: it dies when its parent kills it.
pub const DEMO_STORM_SPIN_ELF: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/demo-storm-spin.elf"));

/// Prebuilt ELF payload whose THREAD writes the byte below its stack — the guard page the
/// kernel put there (TASK-0364 P4, RFC-0124 §4): the process ends with a store fault. A guard
/// that took the write lets the leader see its thread end, and it exits 7.
pub const DEMO_THREAD_OVERFLOW_ELF: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/demo-thread-overflow.elf"));

/// Prebuilt ELF payload whose THREAD calls `exit(42)` under a leader that yields for ever:
/// the process ends with the thread's status (ADR-0105).
pub const DEMO_THREAD_EXIT_ELF: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/demo-thread-exit.elf"));

/// Manifest used by selftests when staging `demo.exit0` through bundlemgrd.
pub const DEMO_EXIT0_MANIFEST_TOML: &str = r#"name = \"demo.exit0\"
version = \"0.0.1\"
abilities = [\"demo\"]
caps = []
min_sdk = \"0.1.0\"
publisher = \"0123456789abcdef0123456789abcdef\"
sig = \"2222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222\""#;
