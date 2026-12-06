// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: why a spawn was refused — the kernel's errors and their stable boot-gate reason
//! (RFC-0013). Split out of `task/mod.rs` by the structure ratchet.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Unstable (the reasons' numbers are the ABI's, `SYSCALL_SPAWN_LAST_ERROR`)
//! TEST_COVERAGE: `KSELFTEST: spawn reasons ok` (every QEMU boot)
//! INVARIANTS: every error has a reason; a reason's number never changes

use super::life::Refused;
use crate::cap::CapError;
use crate::ipc;
use crate::mm::AddressSpaceError;

/// Spawn failure taxonomy used by boot gates (RFC-0013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnFailReason {
    /// Unknown/unspecified failure reason.
    Unknown,
    /// Allocation or memory exhaustion.
    OutOfMemory,
    /// Capability table exhausted.
    CapTableFull,
    /// IPC endpoint quota exhausted.
    EndpointQuota,
    /// Address space mapping or handle error.
    MapFailed,
    /// Invalid or malformed payload/arguments.
    InvalidPayload,
    /// Spawn denied by policy (if gating applies at the spawn boundary).
    DeniedByPolicy,
}

impl SpawnFailReason {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::OutOfMemory => 1,
            Self::CapTableFull => 2,
            Self::EndpointQuota => 3,
            Self::MapFailed => 4,
            Self::InvalidPayload => 5,
            Self::DeniedByPolicy => 6,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::OutOfMemory => "oom",
            Self::CapTableFull => "cap-table-full",
            Self::EndpointQuota => "endpoint-quota",
            Self::MapFailed => "map-failed",
            Self::InvalidPayload => "invalid-payload",
            Self::DeniedByPolicy => "denied-by-policy",
        }
    }
}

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

/// Maps spawn errors into the stable boot-gate reason taxonomy (RFC-0013).
pub fn spawn_fail_reason(err: &SpawnError) -> SpawnFailReason {
    use SpawnError::*;
    match err {
        InvalidParent | InvalidEntryPoint | InvalidStackPointer | BootstrapNotEndpoint => {
            SpawnFailReason::InvalidPayload
        }
        Capability(CapError::NoSpace) => SpawnFailReason::CapTableFull,
        Capability(_) => SpawnFailReason::InvalidPayload,
        Ipc(ipc::IpcError::NoSpace) => SpawnFailReason::EndpointQuota,
        Ipc(_) => SpawnFailReason::InvalidPayload,
        AddressSpace(AddressSpaceError::AsidExhausted) => SpawnFailReason::MapFailed,
        AddressSpace(AddressSpaceError::Mapping(_)) => SpawnFailReason::MapFailed,
        AddressSpace(_) => SpawnFailReason::InvalidPayload,
        StackExhausted | RunQueueFull | OutOfMemory => SpawnFailReason::OutOfMemory,
    }
}
