// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the one holder of rngd's secret 32-byte values (ADR-0108 §7): a conditioner output
//! and the generator's key. Wiped on drop and on `wipe`; its `Debug` names the type and never a
//! byte, so no log line, error value or `{:?}` can carry one by accident.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/pipeline.rs (`secret_debug_names_no_byte`), through every pipeline test

/// Overwrite a secret; `black_box` keeps the stores (the buffer counts as read afterwards).
pub fn wipe(bytes: &mut [u8]) {
    bytes.fill(0);
    core::hint::black_box(bytes);
}

/// 32 secret bytes.
pub struct Secret32([u8; 32]);

impl Secret32 {
    /// Take ownership of `bytes`; the caller wipes its own copy.
    pub(crate) const fn new(bytes: [u8; 32]) -> Self {
        Secret32(bytes)
    }

    /// The bytes, for the hash or the cipher that consumes them — never for a line.
    pub(crate) const fn expose(&self) -> &[u8; 32] {
        &self.0
    }

    /// Overwrite in place.
    pub(crate) fn replace(&mut self, bytes: &[u8; 32]) {
        self.0.copy_from_slice(bytes);
    }
}

impl Drop for Secret32 {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl core::fmt::Debug for Secret32 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Secret32(..)")
    }
}
