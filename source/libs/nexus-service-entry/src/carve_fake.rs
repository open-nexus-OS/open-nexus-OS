// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the kernel's side of the heap on the host (TASK-0111 P0) — a [`Fake`] source of
//! mappings with a limit and a table that refuses what it does not know, and a model [`Heap`]
//! wired as the OS glue wires the real one. Test support of `carve.rs`, split out under the
//! structure ratchet.
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (tests only)
//! TEST_COVERAGE: used by `carve.rs`'s unit tests

use std::alloc::Layout;
use std::sync::Mutex;

use super::*;
use crate::extents::scratch::Scratch;
use crate::freelist::{class_for, Central, CLASS_SIZES};
use crate::grow::{direct_len, FIRST_EXTENT, PAGE};
use crate::large::large_size;

/// The kernel's side on the host: mappings with a limit, and a table that refuses a mapping
/// it does not know.
pub(super) struct Fake {
    limit: usize,
    /// What a fresh mapping reads as — `0` like the kernel's, or a mark that shows a write.
    pub(super) fill: u8,
    /// The kernel refuses for a reason that is not memory.
    pub(super) table_full: bool,
    /// The live mappings as `(base, len)`, and the calls of `map`.
    state: Mutex<(Vec<(usize, usize)>, usize)>,
}

impl Fake {
    pub(super) fn new(limit: usize) -> Self {
        Self { limit, fill: 0, table_full: false, state: Mutex::new((Vec::new(), 0)) }
    }

    fn layout(len: usize) -> Layout {
        Layout::from_size_align(len, PAGE).expect("layout")
    }

    /// `(mappings, calls of map)`.
    pub(super) fn census(&self) -> (usize, usize) {
        let state = self.state.lock().expect("lock");
        (state.0.len(), state.1)
    }

    /// The oldest live mapping: `(base, len)`.
    pub(super) fn first(&self) -> (usize, usize) {
        self.state.lock().expect("lock").0[0]
    }

    /// Bytes mapped now: what the process pays for.
    pub(super) fn charged(&self) -> u64 {
        self.state.lock().expect("lock").0.iter().map(|&(_, len)| len as u64).sum()
    }
}

impl Source for &Fake {
    fn map(&self, len: usize) -> Result<usize, Why> {
        assert!(len != 0 && len.is_multiple_of(PAGE), "a mapping is whole pages");
        let mut state = self.state.lock().expect("lock");
        state.1 += 1;
        if self.table_full {
            return Err(Why::Table);
        }
        let charged: usize = state.0.iter().map(|&(_, len)| len).sum();
        if charged.checked_add(len).is_none_or(|sum| sum > self.limit) {
            return Err(Why::Limit);
        }
        // SAFETY: a non-zero layout; freed in `unmap` or `Drop`.
        let base = unsafe { std::alloc::alloc_zeroed(Fake::layout(len)) } as usize;
        if base == 0 {
            return Err(Why::Pool);
        }
        if self.fill != 0 {
            // SAFETY: `len` bytes just allocated.
            unsafe { core::ptr::write_bytes(base as *mut u8, self.fill, len) };
        }
        state.0.push((base, len));
        Ok(base)
    }

    unsafe fn unmap(&self, base: usize, len: usize) -> bool {
        let mut state = self.state.lock().expect("lock");
        let Some(at) = state.0.iter().position(|&m| m == (base, len)) else {
            return false;
        };
        state.0.remove(at);
        // SAFETY: allocated in `map` with this layout; the caller is done with it.
        unsafe { std::alloc::dealloc(base as *mut u8, Fake::layout(len)) };
        true
    }

    fn figures(&self) -> (u64, u64) {
        (self.charged(), self.limit as u64)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        for &(base, len) in &self.state.lock().expect("lock").0 {
            // SAFETY: as `unmap`; the heap over it ended before its source.
            unsafe { std::alloc::dealloc(base as *mut u8, Fake::layout(len)) };
        }
    }
}

/// A heap wired as the OS glue wires the real one, without threads: direct first, then the
/// class lists, the large list, the carver.
pub(super) struct Heap<'a> {
    fake: &'a Fake,
    pub(super) scratch: Scratch,
    pub(super) carver: Carver<&'a Fake>,
    pub(super) large: LargeList,
    lists: Central,
    pub(super) direct: Direct,
}

impl<'a> Heap<'a> {
    pub(super) fn new(fake: &'a Fake) -> Self {
        let mut scratch = Scratch::empty();
        let (base, bits) = (scratch.memory(FIRST_EXTENT), scratch.bitmap(FIRST_EXTENT));
        let mut carver = Carver::new(fake);
        // SAFETY: one thread; a zero bitmap sized for the extent; the scratch heap's own
        // memory, alive as long as the table beside it.
        unsafe { carver.first(&scratch.extents, base, FIRST_EXTENT, bits) }.expect("slot 0");
        Self {
            fake,
            scratch,
            carver,
            large: LargeList::empty(),
            lists: Central::empty(),
            direct: Direct::new(),
        }
    }

    pub(super) fn alloc(&mut self, size: usize, align: usize) -> Result<usize, Refusal> {
        let extents = &self.scratch.extents;
        if let Some(len) = direct_len(size, align) {
            return self.direct.map(&self.fake, len);
        }
        if let Some(class) = class_for(size, align) {
            // SAFETY: the lists hold only blocks `free` parked.
            if let Some(addr) = unsafe { self.lists.pop(class) } {
                extents.hand_out(addr);
                return Ok(addr);
            }
            return self.carver.carve(extents, &mut self.large, CLASS_SIZES[class], 16);
        }
        match large_size(size, align) {
            Some(size) => match self.large.take(size) {
                Some(addr) => Ok(addr),
                None => self.carver.carve(extents, &mut self.large, size, 16),
            },
            None => self.carver.carve(extents, &mut self.large, size, align),
        }
    }

    pub(super) fn free(&mut self, addr: usize, size: usize, align: usize) -> Result<(), Refused> {
        if let Some(len) = direct_len(size, align) {
            // SAFETY: the tests free what `alloc` handed out — or what it did not, to be
            // refused; the fake compares addresses and touches nothing it does not know.
            return unsafe { self.direct.unmap(&self.fake, addr, len) };
        }
        if let Some(class) = class_for(size, align) {
            self.scratch.extents.claim(addr)?;
            // SAFETY: claimed, carved for this class, on no list.
            unsafe { self.lists.push(class, addr) };
        } else if let Some(size) = large_size(size, align) {
            let _ = self.large.park(addr, size);
        }
        Ok(())
    }
}
