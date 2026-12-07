// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the decoder's memory is the caller's to bound (RFC-0123 §1, §2): every buffer is
//! taken from a [`Budget`] before it is allocated, an allocation the budget allows may still be
//! refused by the allocator, and the peak is what the open line reports.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/reject.rs (`test_reject_work_memory_over_budget`)

use crate::Error;
use alloc::vec::Vec;

/// The decoder's own memory: what it may take and what it took at most.
#[derive(Debug, Clone)]
pub struct Budget {
    limit: usize,
    used: usize,
    peak: usize,
}

impl Budget {
    pub(crate) const fn new(limit: usize) -> Self {
        Self { limit, used: 0, peak: 0 }
    }

    /// The most bytes held at one time.
    pub(crate) const fn peak(&self) -> usize {
        self.peak
    }

    fn take(&mut self, bytes: usize) -> Result<(), Error> {
        let used = self.used.checked_add(bytes).ok_or(Error::TooLarge)?;
        if used > self.limit {
            return Err(Error::TooLarge);
        }
        self.used = used;
        self.peak = self.peak.max(used);
        Ok(())
    }

    /// Gives `bytes` back (a buffer of a finished stage).
    pub(crate) fn give(&mut self, bytes: usize) {
        self.used = self.used.saturating_sub(bytes);
    }

    /// A zeroed buffer of `len` elements, counted and refusable.
    pub(crate) fn vec<T: Clone + Default>(&mut self, len: usize) -> Result<Vec<T>, Error> {
        let bytes = len.checked_mul(core::mem::size_of::<T>()).ok_or(Error::TooLarge)?;
        self.take(bytes)?;
        let mut v = Vec::new();
        if v.try_reserve_exact(len).is_err() {
            self.give(bytes);
            return Err(Error::OutOfMemory);
        }
        v.resize(len, T::default());
        Ok(v)
    }
}

/// A buffer a band takes for itself while it renders: not counted (a band's scratch is bounded
/// by its batch), refusable.
pub(crate) fn scratch<T: Clone + Default>(len: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
    v.resize(len, T::default());
    Ok(v)
}
