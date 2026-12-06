// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one batch of a squeeze (RFC-0100 §5, TASK-0333 6f-1, ADR-0087) over a parked child's
//! address space — the space side of `task_squeeze` (69). The child's lazy regions are walked in
//! address order from the caller's cursor; a page of an object the rule allows (the syscall shell
//! decides `allowed`: `vmo_lifetime::squeeze_allowed` over the child's own objects) goes
//! through `vmo::squeeze`'s three steps. A batch examines at most [`BATCH_PAGES`] committed
//! pages and scans at most [`SCAN_PAGES`] page words, so no syscall takes a whole process's
//! time (16 pages ≈ 0.8 ms on the board's core, 6f-0's measurement); the space is held to
//! copy a page out and again to enter its record, never across the codec. The PTE of every
//! page that gave
//! its frame up is cleared with the space held, ONE shootdown runs with the space released (no
//! lock across a wait for another hart, RFC-0102; idle harts flush at their next dispatch), and
//! only then do the frames go back to the pool — no hart can reach a frame the pool handed on.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional (TASK-0333 6f-1)
//! API_STABILITY: Internal (the record is `nexus_abi::SqueezeBatch` v1)
//! TEST_COVERAGE: `KSELFTEST: task squeeze ok (…)` on every lane and the board (the PTEs cleared,
//!   the pool's frames back, every page back byte-exact); `SELFTEST: exec child squeeze ok (…)`
//! INVARIANTS: the child is parked and stays so for the batch, under no kernel lock: only its
//!   parent task thaws it (`task::life`: an order's authority is the parent's pid), and that
//!   task is the caller, inside this syscall; the kernel's own kill of the child ends the walk
//!   at its next hold — the space is gone, or its slot holds another's (`owned_by`); a frame is
//!   freed only after the shootdown that follows its PTE's clearing; user memory never starts
//!   at address 0 (the cursor's `0` is "done").

use alloc::vec::Vec;

use super::address_space::{AddressSpace, AddressSpaceManager};
use super::frame_pool;
use super::page_table::PAGE_SIZE;
use super::vmo::squeeze::{encode, record_page, take_page, PageOutcome, Read};
use crate::frames::Block;
use crate::lazy::page_index;
use crate::lazy::store::Spare;
use crate::va_space::VaRegion;

/// Committed pages one batch examines at most.
pub const BATCH_PAGES: usize = 16;
/// Page words one batch scans at most (absent and squeezed pages cost a look each).
pub const SCAN_PAGES: usize = 4096;
/// The batch record's layout version.
pub const BATCH_VERSION: u32 = 1;
/// The record's 64-bit fields.
pub const BATCH_FIELDS: u32 = 5;
/// The record's bytes.
pub const BATCH_BYTES: usize = 8 + BATCH_FIELDS as usize * 8;

/// What one batch did — the record `task_squeeze` writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    /// Pages recorded in their object's store.
    pub squeezed: u64,
    /// Pages of zeroes uncommitted.
    pub zero: u64,
    /// Committed pages kept as they are (their block over a record, or no frame for the store).
    pub kept: u64,
    /// Frames the stores took.
    pub taken: u64,
    /// Bytes of the records written (length fields and blocks).
    pub stored: u64,
}

impl Batch {
    /// The record: version, field count, the fields in order, little-endian.
    #[must_use]
    pub fn encode(&self) -> [u8; BATCH_BYTES] {
        let mut out = [0u8; BATCH_BYTES];
        out[0..4].copy_from_slice(&BATCH_VERSION.to_le_bytes());
        out[4..8].copy_from_slice(&BATCH_FIELDS.to_le_bytes());
        let fields = [self.squeezed, self.zero, self.kept, self.taken, self.stored];
        for (i, value) in fields.iter().enumerate() {
            out[8 + i * 8..16 + i * 8].copy_from_slice(&value.to_le_bytes());
        }
        out
    }
}

/// One batch from `from_va` over the lazy regions of the space `handle` whose object `allowed`
/// names. Answers the address the next batch starts at, `0` when the walk reached the end (or
/// the space is gone). The space is held a page's step at a time; the shootdown that follows
/// waits for the other harts with nothing held (RFC-0102), and the frames go back after it.
pub fn run(
    spaces: &AddressSpaceManager,
    (handle, child): (super::AsHandle, crate::types::Pid),
    from_va: usize,
    allowed: &[u32],
    batch: &mut Batch,
) -> usize {
    let mut spare = Spare::new();
    let mut freed: Vec<u64> = Vec::with_capacity(BATCH_PAGES);
    let (mut examined, mut scanned, mut next) = (0usize, 0usize, from_va);
    // A page goes in two holds of the space with the codec between them, under none (TASK-0330
    // P10: a batch in one hold was 0.8 ms on the board, a page's codec call in one 115 us on
    // the counted lanes). The child stays parked between two holds and its regions are read
    // anew in each; every frame taken is freed after the one shootdown below. A kill ends the
    // walk: its space is gone at the next hold, or the slot is another's.
    let hold = || spaces.get(handle).ok().filter(|space| space.owned_by(child));
    let mut raw = None;
    while examined < BATCH_PAGES && scanned < SCAN_PAGES {
        // The first hold: the next committed page, copied to this hart's working memory.
        let Some(space) = hold() else {
            next = 0;
            break;
        };
        raw = Some(space.raw());
        let found = find(&space, next, allowed, (SCAN_PAGES - scanned).min(STEP_SCAN));
        drop(space);
        (next, scanned) = (found.next, scanned + found.scanned);
        let Some((page, read)) = found.page else {
            if next == 0 {
                break;
            }
            continue;
        };
        examined += 1;
        // Nothing held: the two frames a record lands in at most (what is left goes back
        // below), and the codec.
        while spare.missing() > 0 {
            let Ok(block) = frame_pool::alloc(0) else { break };
            if spare.put(block.base).is_err() {
                frame_pool::free(block);
                break;
            }
        }
        let read = encode(read);
        // The second hold: the page as it was found — its record entered, its PTE cleared (a
        // page committed but never mapped here has none); the frame after the shootdown.
        let Some(mut space) = hold() else {
            next = 0;
            break;
        };
        let held = spare.held();
        let outcome = match page.still(&space) {
            true => record_page(page.vmo, page.index, page.frame, read, &mut spare),
            false => PageOutcome::Untouched,
        };
        batch.taken += (held - spare.held()) as u64;
        let frame = match outcome {
            PageOutcome::Untouched => None,
            PageOutcome::Kept => {
                batch.kept += 1;
                None
            }
            PageOutcome::Zero(frame) => {
                batch.zero += 1;
                Some(frame)
            }
            PageOutcome::Squeezed { frame, bytes } => {
                batch.squeezed += 1;
                batch.stored += bytes as u64;
                Some(frame)
            }
        };
        if let Some(frame) = frame {
            let _ = space.page_table_mut().unmap_leaf(page.va);
            freed.push(frame);
        }
    }
    if let Some(raw) = raw.filter(|_| !freed.is_empty()) {
        let _ = crate::smp::tlb::shootdown_of(raw);
    }
    for pa in freed.into_iter().chain(spare.drain()) {
        frame_pool::free(Block { base: pa, order: 0 });
    }
    next
}

/// A committed page a look found.
struct Page {
    va: usize,
    vmo: u32,
    index: usize,
    frame: u64,
}

impl Page {
    /// Whether `space` still records the page as the look found it: a lazy region of the same
    /// object over its address, settled. Its object then lived all the while — a region names
    /// it — and nobody maps into a parked child's space.
    fn still(&self, space: &AddressSpace) -> bool {
        space.va_space().find(self.va).is_some_and(|r| {
            squeezable(&r, self.vmo) && page_index(r.va, r.offset, self.va) == self.index
        })
    }
}

/// A region whose pages a squeeze may take: lazy, of the object `vmo`, and not between two
/// holds of an unmap (`VaRegion::unsettled`).
fn squeezable(region: &VaRegion, vmo: u32) -> bool {
    region.lazy && !region.unsettled && region.vmo == vmo
}

/// What one look at the space found.
struct Found {
    /// The next committed page, taken into this hart's working memory.
    page: Option<(Page, Read)>,
    /// Where the next look starts; 0: the walk reached the end.
    next: usize,
    scanned: usize,
}

/// Page words one hold scans at most.
const STEP_SCAN: usize = 64;

/// One hold's look: the first committed page at or after `from_va` in the regions `allowed`
/// names, within `scan` page words.
fn find(space: &AddressSpace, from_va: usize, allowed: &[u32], scan: usize) -> Found {
    let mut scanned = 0usize;
    let regions = space
        .va_space()
        .regions()
        .iter()
        .filter(|r| allowed.iter().any(|&vmo| squeezable(r, vmo)) && r.va + r.len > from_va);
    for region in regions {
        let mut va = from_va.max(region.va);
        while va < region.va + region.len {
            if scanned == scan {
                return Found { page: None, next: va, scanned };
            }
            scanned += 1;
            let index = page_index(region.va, region.offset, va);
            if let Some((frame, read)) = take_page(region.vmo, index) {
                let page = Page { va, vmo: region.vmo, index, frame };
                return Found { page: Some((page, read)), next: va + PAGE_SIZE, scanned };
            }
            va += PAGE_SIZE;
        }
    }
    Found { page: None, next: 0, scanned }
}
