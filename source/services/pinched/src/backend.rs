// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the backend seam (RFC-0122 §6). A job runs on a backend: the local one — the
//! broker's pool, or a worker process, which of the two is the kind's trust — is built; the
//! remote one, a job travelling to another device, is named and refused. Through the seam
//! travel a job's bytes and its parameters; a capability never does, which is why a remote
//! job will be a copy of its object's bytes and never the object. The determinism contract
//! holds over every backend: a job's result is the same bytes on one thread and on many.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit test below (`test_reject_remote_backend_until_built`); tests/contract.rs
//! ADR: docs/adr/0045-pinched-compute-broker-and-backends.md

use crate::protocol::{BACKEND_LOCAL, BACKEND_REMOTE, STATUS_BACKEND_UNBUILT, STATUS_MALFORMED};

/// Where a job runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// This device: the broker's pool for a trusted kind, the client's worker process for
    /// an untrusted one.
    Local,
    /// Another device. Named so the wire and the queue have its place; not built.
    Remote,
}

impl Backend {
    /// The backend a submit's byte asks for, or the status that refuses it: the remote one
    /// by name until it is built, anything else as malformed.
    pub const fn select(byte: u8) -> Result<Self, u32> {
        match byte {
            BACKEND_LOCAL => Ok(Self::Local),
            BACKEND_REMOTE => Err(STATUS_BACKEND_UNBUILT),
            _ => Err(STATUS_MALFORMED),
        }
    }

    /// Whether jobs can run on this backend today.
    #[must_use]
    pub const fn built(self) -> bool {
        matches!(self, Self::Local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reject_remote_backend_until_built() {
        assert_eq!(Backend::select(BACKEND_LOCAL), Ok(Backend::Local));
        assert_eq!(Backend::select(BACKEND_REMOTE), Err(STATUS_BACKEND_UNBUILT));
        assert_eq!(Backend::select(2), Err(STATUS_MALFORMED));
        assert!(Backend::Local.built());
        // The day this fails, the remote backend exists: `select` must stop refusing it in
        // the same change, and the seam's rule (bytes travel, capabilities never) needs its
        // own proof.
        assert!(!Backend::Remote.built());
    }
}
