// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Stable error-name table (ADR-0054 family): every [`AbiError`] variant named
//! individually, NO catch-all — a new variant must fail compilation until someone
//! names it here. Split out of `helpers.rs` (structure-gate).

use nexus_abi::AbiError;

pub(crate) fn abi_error_label(err: AbiError) -> &'static str {
    match err {
        AbiError::InvalidSyscall => "invalid-syscall",
        AbiError::CapabilityDenied => "capability-denied",
        AbiError::IpcFailure => "ipc-failure",
        AbiError::TransferFailed => "transfer-failed",
        AbiError::ChildUnavailable => "child-unavailable",
        AbiError::NoSuchPid => "no-such-pid",
        AbiError::InvalidArgument => "invalid-argument",
        AbiError::TimedOut => "timed-out",
        AbiError::WouldBlock => "would-block",
        AbiError::AlreadyExists => "already-exists",
        AbiError::BadAddress => "bad-address",
        AbiError::OutOfMemory => "out-of-memory",
        AbiError::NoSpace => "no-space",
        AbiError::NotFound => "not-found",
        AbiError::Busy => "busy",
        AbiError::Frozen => "frozen",
        AbiError::OverLimit => "over-limit",
        AbiError::Unknown => "unknown-errno",
        AbiError::Unsupported => "unsupported",
    }
}
