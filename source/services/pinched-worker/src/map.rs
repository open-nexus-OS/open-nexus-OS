// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a memory object mapped for the length of one job — the one place this process
//! turns an address into a slice. A job's input is mapped read-only: the broker sealed it,
//! so the kernel lets nobody write it and the bytes a parser checked are the bytes it reads.
//! A job's own object is mapped writable and is the worker's to fill until it answers; its
//! client reads it after the event.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker `SELFTEST: picture decode ok`

#![allow(unsafe_code)]

use nexus_abi::page_flags::{READ, USER, VALID, WRITE};

const PAGE: usize = 4096;

/// A mapped object; unmapped when dropped.
pub(crate) struct Mapping {
    va: usize,
    len: usize,
}

impl Mapping {
    /// Maps the whole object in `slot`. `None`: the slot holds no object, or the kernel
    /// refused (a writable map of a sealed object, a full address space).
    pub(crate) fn of(slot: u32, writable: bool) -> Option<Self> {
        let mut query = nexus_abi::CapQuery::default();
        nexus_abi::cap_query(slot, &mut query).ok()?;
        let len = usize::try_from(query.len).ok().filter(|len| *len != 0 && len % PAGE == 0)?;
        let flags = VALID | READ | USER | if writable { WRITE } else { 0 };
        let va = nexus_abi::vm_map(slot, 0, len, flags).ok()?;
        Some(Self { va, len })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        // SAFETY: `va..va + len` is mapped readable until `self` drops, and this process
        // holds no other reference into it.
        unsafe { core::slice::from_raw_parts(self.va as *const u8, self.len) }
    }

    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, mapped writable (`of(.., true)`); `&mut self` makes this the one
        // reference in this process.
        unsafe { core::slice::from_raw_parts_mut(self.va as *mut u8, self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = nexus_abi::vm_unmap(self.va, self.len);
    }
}
