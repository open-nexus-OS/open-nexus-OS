// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: keystored's key-value side and its device key over the state store — the rules
//!   of what an answer of the store means, pure, over a trait the OS half fills
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal)
//! TEST_COVERAGE: tests/store_contract.rs (a store that refuses, one that has not answered,
//!   the device key that is not made twice)
//!
//! PUBLIC API:
//!   - Backend: the state store as keystored asks it (statefs on the OS; a fake in the tests)
//!   - KeyStore: get / put / delete, the device key read, re-read and made once
//!   - status_from_statefs_error: the wire status of a store's error
//!
//! INVARIANTS (RFC-0139, "keystored's fallback to memory" removed):
//!   - There is no second store. A store that refuses this service (`AccessDenied`), has not
//!     answered (`Unavailable`), is damaged or failed is the error of that one op. It is never
//!     replaced by an empty map: that turned a refusal into "nothing is stored here".
//!   - Without a store every op answers `Unavailable`.
//!   - A device key is made only after the store said that it holds none (`Ok(None)`, the
//!     mounted disk's NOT_FOUND). After any error none is made: a second key would orphan
//!     every record sealed under the first.
//!   - A new device key is checkpointed (both regions of the disk) before it is used.
//!
//! ADR: docs/adr/0017-service-architecture.md, RFC-0139

extern crate alloc;

use alloc::vec::Vec;

use statefs::StatefsError;
use zeroize::Zeroizing;

use crate::protocol::{
    STATUS_DENY, STATUS_MALFORMED, STATUS_NOT_FOUND, STATUS_TOO_LARGE, STATUS_UNSUPPORTED,
};

/// The state store as keystored's key-value side and its device key ask it.
pub trait Backend {
    /// The value under `key` of `sender`'s scope; `Ok(None)` only if the store said NOT_FOUND.
    fn get(&mut self, sender: u64, key: &[u8]) -> Result<Option<Vec<u8>>, StatefsError>;
    /// Stores `value` under `key` of `sender`'s scope.
    fn put(&mut self, sender: u64, key: &[u8], value: &[u8]) -> Result<(), StatefsError>;
    /// Deletes `key` of `sender`'s scope; `false` if there was none.
    fn delete(&mut self, sender: u64, key: &[u8]) -> Result<bool, StatefsError>;
    /// The device key's seed; `Ok(None)` only if the store said NOT_FOUND.
    fn load_device_key(&mut self) -> Result<Option<[u8; 32]>, StatefsError>;
    /// Stores the device key's seed.
    fn store_device_key(&mut self, seed: &[u8; 32]) -> Result<(), StatefsError>;
    /// Puts every key into both regions of the disk; `Ok` only if the store did.
    fn checkpoint(&mut self) -> Result<(), StatefsError>;
}

/// Where the device key that is in memory now came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// It was here, or on the disk.
    Held,
    /// The store said that there was none: it is new.
    Made,
}

/// Why there is no device key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoKey {
    /// No entropy to make one from.
    Entropy,
    /// The store did not say "none", or did not take the new one.
    Store(StatefsError),
}

/// keystored's store: the backend, and the device key's seed once it was read or made.
pub struct KeyStore<B> {
    backend: Option<B>,
    device_key_bytes: Option<[u8; 32]>,
}

impl<B: Backend> KeyStore<B> {
    /// The store over `backend` (`None`: there is none, every op is `Unavailable`), and the
    /// error of the first look for the device key, if it failed. That error is not "no key":
    /// the key is read again when it is needed.
    pub fn open(backend: Option<B>) -> (Self, Option<StatefsError>) {
        let mut store = Self { backend, device_key_bytes: None };
        let failed = match store.backend.as_mut().map(Backend::load_device_key) {
            Some(Ok(seed)) => {
                store.device_key_bytes = seed;
                None
            }
            Some(Err(err)) => Some(err),
            None => Some(StatefsError::Unavailable),
        };
        (store, failed)
    }

    fn backend(&mut self) -> Result<&mut B, StatefsError> {
        self.backend.as_mut().ok_or(StatefsError::Unavailable)
    }

    /// The value under `key` of `sender`'s scope.
    pub fn get(&mut self, sender: u64, key: &[u8]) -> Result<Option<Vec<u8>>, StatefsError> {
        self.backend()?.get(sender, key)
    }

    /// Stores `value` under `key` of `sender`'s scope.
    pub fn put(&mut self, sender: u64, key: &[u8], value: &[u8]) -> Result<(), StatefsError> {
        self.backend()?.put(sender, key, value)
    }

    /// Deletes `key` of `sender`'s scope; `false` if there was none.
    pub fn delete(&mut self, sender: u64, key: &[u8]) -> Result<bool, StatefsError> {
        self.backend()?.delete(sender, key)
    }

    /// The device key's seed as it is in memory.
    #[must_use]
    pub fn device_key_bytes(&self) -> Option<[u8; 32]> {
        self.device_key_bytes
    }

    /// Reads the device key's seed from the store again. `Ok(None)`: the store holds none.
    pub fn reload_device_key(&mut self) -> Result<Option<[u8; 32]>, StatefsError> {
        let seed = self.backend()?.load_device_key()?;
        if seed.is_some() {
            self.device_key_bytes = seed;
        }
        Ok(seed)
    }

    /// The device key's seed: the store's, or — only if the store said that it holds none — a
    /// new one from `entropy`, stored and checkpointed before it is returned. An error of the
    /// store asks no entropy and writes nothing.
    pub fn ensure_device_key<E>(&mut self, entropy: E) -> Result<(Key, [u8; 32]), NoKey>
    where
        E: FnOnce(usize) -> Option<Zeroizing<Vec<u8>>>,
    {
        let stored = self.reload_device_key().map_err(NoKey::Store)?;
        // A seed in memory is a key as well: no second one beside it.
        if let Some(seed) = stored.or(self.device_key_bytes) {
            return Ok((Key::Held, seed));
        }
        let bytes = entropy(32).ok_or(NoKey::Entropy)?;
        let seed: Zeroizing<[u8; 32]> =
            Zeroizing::new(bytes.as_slice().try_into().map_err(|_| NoKey::Entropy)?);
        let backend = self.backend().map_err(NoKey::Store)?;
        backend.store_device_key(&seed).map_err(NoKey::Store)?;
        // One PUT lies in one region only: the key every sealed record hangs on goes into both
        // before anything is sealed under it. A start after a failure here reads it back.
        backend.checkpoint().map_err(NoKey::Store)?;
        self.device_key_bytes = Some(*seed);
        Ok((Key::Made, *seed))
    }
}

/// keystored's wire status of a store's error.
#[must_use]
pub fn status_from_statefs_error(err: StatefsError) -> u8 {
    match err {
        StatefsError::NotFound => STATUS_NOT_FOUND,
        StatefsError::AccessDenied => STATUS_DENY,
        StatefsError::ValueTooLarge | StatefsError::KeyTooLong => STATUS_TOO_LARGE,
        StatefsError::InvalidKey | StatefsError::Corrupted => STATUS_MALFORMED,
        StatefsError::IoError | StatefsError::ReplayLimitExceeded => STATUS_UNSUPPORTED,
        // TASK-0025 envelope refusals (integrity/anti-rollback) => deny.
        StatefsError::IntegrityViolation | StatefsError::RollbackDetected => STATUS_DENY,
        // RFC-0072 EDQUOTA: the store is full for this subject — a size-class refusal.
        StatefsError::QuotaExceeded => STATUS_TOO_LARGE,
        // Transient quiesce that outlived the client's retry budget.
        StatefsError::Busy => STATUS_UNSUPPORTED,
        // RFC-0139: neither is an absence, and no caller may take one for it.
        StatefsError::Unavailable => nexus_wire::vault::STATUS_UNAVAILABLE,
        StatefsError::Damaged => nexus_wire::vault::STATUS_DAMAGED,
    }
}
