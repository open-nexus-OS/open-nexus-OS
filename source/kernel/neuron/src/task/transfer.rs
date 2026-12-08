// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a capability handed from a task to its child — derived in a hold of the giver's
//! process lock, installed in a hold of the receiver's, never both at once. Who may hand what to
//! whom is the syscall's question (`syscall::api::caps`). Split out of `task/mod.rs` by the
//! structure ratchet.
//! OWNERS: @kernel-sched-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `KSELFTEST: cap transfer rules ok (` (every QEMU boot), `task/tests.rs`
//! INVARIANTS: the rights only shrink; one process lock at a time

use super::{Pid, TaskTable};
use crate::cap::{CapError, Rights};

/// Error returned when transferring capabilities between tasks.
#[must_use = "transfer errors must be handled explicitly"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferError {
    /// Parent PID does not exist.
    InvalidParent,
    /// Child PID does not exist.
    InvalidChild,
    /// Capability operation failed.
    Capability(CapError),
}

/// Internal transfer intent used to centralize capability transfer semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferMode {
    CopyAllocate,
    CopyToSlot(usize),
}

impl From<CapError> for TransferError {
    fn from(value: CapError) -> Self {
        Self::Capability(value)
    }
}

impl TaskTable {
    /// Duplicates a capability from `parent` into `child` with a rights subset.
    pub fn transfer_cap(
        &mut self,
        parent: Pid,
        child: Pid,
        parent_slot: usize,
        rights: Rights,
    ) -> Result<usize, TransferError> {
        self.transfer_cap_with_mode(parent, child, parent_slot, rights, TransferMode::CopyAllocate)
    }

    fn transfer_cap_with_mode(
        &mut self,
        parent: Pid,
        child: Pid,
        parent_slot: usize,
        rights: Rights,
        mode: TransferMode,
    ) -> Result<usize, TransferError> {
        let giver = self.task(parent).ok_or(TransferError::InvalidParent)?;
        let receiver = self.task(child).ok_or(TransferError::InvalidChild)?;
        // ADR-0105: a capability is handed to a process. A thread has no table of its own —
        // the one it reaches is its process's, the giver's own when it is the giver's thread.
        if receiver.process_pid() != child {
            return Err(TransferError::InvalidChild);
        }
        let derived = giver.caps().dup(parent_slot, rights)?;
        // A gift is given in a hold that reads the receiver `Live` (TASK-0330 P10): its exit's
        // claim takes its table in a hold of the same lock, so no capability lands in a table
        // nobody tears down. The refused capability is dropped after the hold.
        let mut caps = receiver.caps();
        if !caps.live() {
            drop(caps);
            return Err(TransferError::InvalidChild);
        }
        match mode {
            TransferMode::CopyAllocate => caps.allocate(derived).map_err(TransferError::from),
            TransferMode::CopyToSlot(child_slot) => {
                caps.set_if_empty(child_slot, derived).map_err(TransferError::from)?;
                Ok(child_slot)
            }
        }
    }

    /// Duplicates a capability from `parent` into `child` at an explicit slot.
    pub fn transfer_cap_to_slot(
        &mut self,
        parent: Pid,
        child: Pid,
        parent_slot: usize,
        rights: Rights,
        child_slot: usize,
    ) -> Result<(), TransferError> {
        let _ = self.transfer_cap_with_mode(
            parent,
            child,
            parent_slot,
            rights,
            TransferMode::CopyToSlot(child_slot),
        )?;
        Ok(())
    }
}
