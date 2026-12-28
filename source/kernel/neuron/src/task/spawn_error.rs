// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: why a spawn — a process's by `exec`, a thread's by `thread_spawn` — was refused:
//! the kernel's errors, which the syscall answers as an errno (`trap::errno::spawn_errno`).
//! Split out of `task/mod.rs` by the structure ratchet.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the refusals at boot (`KSELFTEST: exec …`, `SELFTEST: thread stack bounds ok`)
//! INVARIANTS: every error has an errno

use super::life::Refused;
use crate::cap::CapError;
use crate::ipc;
use crate::mm::AddressSpaceError;

/// Error returned when spawning a new task.
#[must_use = "spawn errors must be handled explicitly"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnError {
    /// Parent PID does not exist.
    InvalidParent,
    /// Entry point does not fit in the machine address space.
    InvalidEntryPoint,
    /// Stack pointer does not fit in the machine address space.
    InvalidStackPointer,
    /// Bootstrap capability was not an endpoint.
    BootstrapNotEndpoint,
    /// Capability lookup failed.
    Capability(CapError),
    /// IPC enqueue failed while delivering the bootstrap message.
    Ipc(ipc::IpcError),
    /// Address-space operation failed.
    AddressSpace(AddressSpaceError),
    /// Stack allocator ran out of physical pages.
    StackExhausted,
    /// Scheduler runqueue rejected enqueue due to bounded capacity.
    RunQueueFull,
    /// The kernel heap above its reserve cannot hold a new task — its record and its capability
    /// table (ADR-0091): `ENOMEM` to the caller, never an allocation panic.
    OutOfMemory,
    /// The paying process is at its memory limit (ADR-0118): the image's own objects at an
    /// exec, a thread's stack — and an object `vmo_create` was asked for, which answers with the
    /// same error. `EDQUOT`; nothing was made and the charge is as it was.
    OverLimit,
}

impl From<CapError> for SpawnError {
    fn from(value: CapError) -> Self {
        Self::Capability(value)
    }
}

impl From<ipc::IpcError> for SpawnError {
    fn from(value: ipc::IpcError) -> Self {
        Self::Ipc(value)
    }
}

impl From<AddressSpaceError> for SpawnError {
    fn from(value: AddressSpaceError) -> Self {
        Self::AddressSpace(value)
    }
}

/// A birth refused: the lists could not grow, or the parent (a thread's leader) is dying.
impl From<Refused> for SpawnError {
    fn from(value: Refused) -> Self {
        match value {
            Refused::NoMemory => Self::OutOfMemory,
            _ => Self::InvalidParent,
        }
    }
}
