// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a lazy object's pages squeezed and brought back (RFC-0100 §5, TASK-0333 6f-1,
//! ADR-0087) — the object side of the squeeze. One committed page of a parked child's private
//! object goes in three steps ([`take_page`], [`encode`], [`record_page`] — the codec between
//! two holds of the child's space, never under one): a page of zeroes is uncommitted, a page
//! whose block fits a record is recorded in the object's store (`crate::lazy::store`), any
//! other page is kept; the frame goes back to the caller, who returns it to the pool once no
//! TLB can reach it (`mm::squeeze`). [`inflate`] is the way back, from `vmo::commit` — so every path that commits
//! a page brings a squeezed one back: a fresh frame inside the object's reach, the record copied
//! out under the table lock, decoded outside it, checked to be exactly one page, entered. A child
//! module of `vmo`: it reaches the table directly and keeps `vmo.rs` under the ratchet.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional (TASK-0333 6f-1)
//! API_STABILITY: Internal (the order is `SYSCALL_TASK_SQUEEZE`, 69)
//! TEST_COVERAGE: the page table and the store on the host (`crate::lazy`); `KSELFTEST: task
//!   squeeze ok (…)` on every lane and the board; `SELFTEST: exec child squeeze ok (…)`
//! INVARIANTS: the codec never runs under the table lock (a record's bytes are copied in and
//!   out under it); frames are taken before the table lock and returned after it; the codec's
//!   working memory is the hart's own, under no lock; a record that does not decode to one page
//!   is never entered.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicU64, Ordering};

use super::{frame_pool, with, Block, VmoError, VmoId, VmoKind, Within, TABLE};
use crate::lazy::store::{PageMemory, Spare, HEADER, MAX_BLOCK};
use crate::lazy::{SqueezeError, PAGE};
use crate::sync::hart_table::SizeError;
use crate::sync::percpu::PerCpu;
use crate::vmo_lifetime::SqueezeFacts;

/// Pages brought back since boot (`MmStats::inflated_pages`).
static INFLATED: AtomicU64 = AtomicU64::new(0);
/// Records that did not decode — named on the console once each, up to a few.
static DAMAGED: AtomicU64 = AtomicU64::new(0);

/// The direct map as the store's memory: every frame is reachable at its kernel address (the
/// swap stage releases records through it too, `vmo::swap`).
pub(super) struct DirectMap;

impl PageMemory for DirectMap {
    fn read(&self, pa: u64, at: usize, out: &mut [u8]) {
        debug_assert!(at + out.len() <= PAGE);
        // SAFETY: `pa` is a frame of the store (its occupancy word says a record lives there) and
        // the range lies inside it; the caller holds the table lock that owns the store.
        unsafe {
            core::ptr::copy_nonoverlapping(
                crate::phys::phys_to_virt(pa as usize + at) as *const u8,
                out.as_mut_ptr(),
                out.len(),
            );
        }
    }

    fn write(&mut self, pa: u64, at: usize, bytes: &[u8]) {
        debug_assert!(at + bytes.len() <= PAGE);
        // SAFETY: as `read` — a frame the store owns (just taken from `Spare` or holding a free
        // slot of this record), written inside its bounds under the table lock.
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                crate::phys::phys_to_virt(pa as usize + at) as *mut u8,
                bytes.len(),
            );
        }
    }
}

/// The codec's working memory: the encoder's hash table, one block, and the page a squeeze
/// encodes — copied out of its frame, so the codec runs on it with no lock held.
struct Scratch {
    hash: nexus_compress::Table,
    block: [u8; MAX_BLOCK],
    page: [u8; PAGE],
}

/// One working memory per hart, and no lock (TASK-0330 P10): one for the machine was right
/// while the kernel lock made one squeeze or inflate run at a time; behind a lock of its own
/// it would be held across a codec call, with every other hart's squeezed-page fault waiting
/// on it. A hart uses its own with interrupts masked (`PerCpu`) — a trap's context has them
/// masked already. Made on a hart's first use: most harts never squeeze.
static SCRATCH: PerCpu<Option<Box<Scratch>>> = PerCpu::new(None);

/// Sizes the per-hart working memory's slots for a machine of `harts` CPUs.
pub fn size(harts: usize) -> Result<(), SizeError> {
    SCRATCH.size(harts, || None)
}

/// This hart's working memory, made of zeroes on its first use — an empty table, an empty
/// block; never built on a stack (it is larger than a trap may spend). `None`: the kernel heap
/// has none now.
fn scratch(slot: &mut Option<Box<Scratch>>) -> Option<&mut Scratch> {
    if slot.is_none() {
        let layout = core::alloc::Layout::new::<Scratch>();
        // SAFETY: the layout is `Scratch`'s own and not of size zero.
        let raw = unsafe { alloc::alloc::alloc_zeroed(layout) }.cast::<Scratch>();
        if raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is the global allocator's, of `Scratch`'s layout, and all zeroes is a
        // value of it (integers only: `nexus_compress::Table::new()` and an empty block).
        *slot = Some(unsafe { Box::from_raw(raw) });
    }
    slot.as_deref_mut()
}

/// The facts the squeeze rule weighs of the live object `id`, with the ones its child's address
/// space and the task table answer (`None`: no such object).
pub fn facts(
    id: VmoId,
    regions_here: usize,
    mapped_elsewhere: bool,
    named_elsewhere: bool,
) -> Option<SqueezeFacts> {
    with(id, |o| SqueezeFacts {
        lazy: o.kind == VmoKind::Lazy,
        sealed: o.sealed,
        device_named: !o.named.is_empty(),
        unlocked: o.purgeable,
        regions_here,
        mapped_elsewhere,
        named_elsewhere,
    })
}

/// What one page came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageOutcome {
    /// No frame to take (absent, or a record already).
    Untouched,
    /// A page of zeroes, uncommitted: its frame for the caller.
    Zero(u64),
    /// Recorded in `bytes` (length field and block): its frame for the caller.
    Squeezed { frame: u64, bytes: usize },
    /// Kept as it is: its block was over a record, or the store had no frame for it.
    Kept,
}

/// What a squeeze knows of a committed page between its steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// A page of zeroes.
    Zero,
    /// Its bytes are in this hart's working memory ([`take_page`]), not encoded yet.
    Copied,
    /// Its block of this many bytes is in this hart's working memory ([`encode`]).
    Block(usize),
    /// Kept as it is: its block was over a record, or this hart has no working memory.
    Keep,
}

/// The first step of a page's squeeze (TASK-0330 P10: the codec ran with the child's space
/// held, 115 us a page): page `index` of `id` copied into this hart's working memory. Answers
/// its frame and what was read (`None`: no frame to take — absent, or a record already). The
/// caller holds the one space that maps the object (`vmo_lifetime::squeeze_allowed`), so no
/// unmap and no teardown frees the frame under the copy; what the page holds is the parked
/// child's to change, and it runs nothing.
pub fn take_page(id: VmoId, index: usize) -> Option<(u64, Read)> {
    let pa = with(id, |o| o.lazy.as_ref().and_then(|p| p.frame(index))).flatten()?;
    // SAFETY: the page's frame, alive for this call (the caller holds the space whose region
    // names its object); it is read here, never freed.
    let page = unsafe {
        core::slice::from_raw_parts(crate::phys::phys_to_virt(pa as usize) as *const u8, PAGE)
    };
    let read = SCRATCH.with_current(|slot| match scratch(slot) {
        Some(scratch) => {
            scratch.page.copy_from_slice(page);
            Read::Copied
        }
        // Without working memory a page of zeroes still goes: that needs no codec.
        None if page.iter().all(|&b| b == 0) => Read::Zero,
        None => Read::Keep,
    });
    Some((pa, read))
}

/// The second step, with no lock held: the copied page judged — zeroes, or encoded into this
/// hart's working memory, where the block stays until this hart's next codec call (a trap's
/// context has interrupts masked, and the caller makes none before [`record_page`]).
pub fn encode(read: Read) -> Read {
    if read != Read::Copied {
        return read;
    }
    SCRATCH.with_current(|slot| {
        let Some(Scratch { hash, block, page }) = scratch(slot) else { return Read::Keep };
        if page.iter().all(|&b| b == 0) {
            return Read::Zero;
        }
        match nexus_compress::compress(&page[..], &mut block[..], hash) {
            Ok(n) => Read::Block(n),
            Err(_) => Read::Keep,
        }
    })
}

/// The third step — the caller holds the space again and found the page's region as it was:
/// what [`encode`] made of the page is entered, if the page still has the frame `pa` (a page
/// that lost it meanwhile is `Untouched`). A store page the record needs takes one of
/// `spare`'s frames.
pub fn record_page(id: VmoId, index: usize, pa: u64, read: Read, spare: &mut Spare) -> PageOutcome {
    SCRATCH.with_current(|slot| {
        let mut table = TABLE.lock();
        let Some(pages) = table.get_mut(id).and_then(|o| o.lazy.as_mut()) else {
            return PageOutcome::Untouched;
        };
        if pages.frame(index) != Some(pa) {
            return PageOutcome::Untouched;
        }
        match (read, slot.as_deref()) {
            (Read::Zero, _) => match pages.uncommit(index) {
                Ok(frame) => PageOutcome::Zero(frame),
                Err(_) => PageOutcome::Kept,
            },
            (Read::Block(n), Some(scratch)) if n <= scratch.block.len() => {
                match pages.squeeze(index, &scratch.block[..n], spare, &mut DirectMap) {
                    Ok(frame) => PageOutcome::Squeezed { frame, bytes: HEADER + n },
                    Err(_) => PageOutcome::Kept,
                }
            }
            _ => PageOutcome::Kept,
        }
    })
}

/// Bring page `index` of `id` back (ADR-0087) — `vmo::commit` for a page whose word names a
/// record. A fresh frame inside `within` (any frame when `None`), the record copied out under the
/// table lock, decoded outside it, the decoded length checked to be one page, the word switched,
/// the record released. Answers the page's frame; `None` when the page's word moved on between
/// the look and the act (the caller looks again).
pub(super) fn inflate(
    id: VmoId,
    index: usize,
    within: Option<Within>,
) -> Result<Option<usize>, VmoError> {
    let frame = match within {
        None => frame_pool::alloc(0),
        Some(within) => frame_pool::alloc_within(0, within.ranges()),
    }
    .map_err(|_| VmoError::Exhausted)?;
    // The record out of the store and decoded into the frame, in this hart's own working
    // memory; `Ok(None)`: the page's word names no record any more.
    let decoded = SCRATCH.with_current(|own| {
        let Some(scratch) = scratch(own) else { return Err(VmoError::Exhausted) };
        let copied = TABLE
            .lock()
            .get(id)
            .and_then(|o| o.lazy.as_ref())
            .map(|p| p.record(index, &mut scratch.block, &DirectMap));
        let (slot, len) = match copied {
            Some(Ok(record)) => record,
            Some(Err(SqueezeError::NotSqueezed)) => return Ok(None),
            Some(Err(_)) => return Err(damaged(id, index)),
            None => return Err(VmoError::NoSuchObject),
        };
        // SAFETY: a frame just taken from the pool, reachable by nobody until it is entered.
        let page = unsafe {
            core::slice::from_raw_parts_mut(
                crate::phys::phys_to_virt(frame.base as usize) as *mut u8,
                PAGE,
            )
        };
        if nexus_compress::decompress(&scratch.block[..len], page) != Ok(PAGE) {
            return Err(damaged(id, index));
        }
        Ok(Some(slot))
    });
    let slot = match decoded {
        Ok(Some(slot)) => slot,
        other => {
            frame_pool::free(frame);
            return other.map(|_| None);
        }
    };
    let entered = TABLE
        .lock()
        .get_mut(id)
        .and_then(|o| o.lazy.as_mut())
        .map(|p| p.inflated(index, slot, frame.base, &DirectMap));
    match entered {
        Some(Ok(released)) => {
            for pa in released.frames() {
                frame_pool::free(Block { base: pa, order: 0 });
            }
            INFLATED.fetch_add(1, Ordering::Relaxed);
            Ok(Some(frame.base as usize))
        }
        Some(Err(SqueezeError::Changed)) => {
            frame_pool::free(frame);
            Ok(None)
        }
        Some(Err(_)) => {
            frame_pool::free(frame);
            Err(damaged(id, index))
        }
        None => {
            frame_pool::free(frame);
            Err(VmoError::NoSuchObject)
        }
    }
}

/// A record that did not decode to one page: named (the first few), the access refused.
fn damaged(id: VmoId, index: usize) -> VmoError {
    if DAMAGED.fetch_add(1, Ordering::Relaxed) < 4 {
        log_error!(target: "mm", "MM: FAIL inflate (vmo={} page={}) record damaged", id, index);
    }
    VmoError::Damaged
}

/// Pages brought back since boot.
pub fn inflated() -> u64 {
    INFLATED.load(Ordering::Relaxed)
}

/// `(pages held as records, bytes the records occupy, frames the stores hold)` over every live
/// object (`MmStats` v5).
pub fn stats() -> (u64, u64, u64) {
    let table = TABLE.lock();
    table.objects.iter().filter_map(|slot| slot.live()?.lazy.as_ref()).fold(
        (0, 0, 0),
        |(pages, bytes, frames), p| {
            let (_, b, f) = p.store_stats();
            (pages + p.squeezed() as u64, bytes + b as u64, frames + f as u64)
        },
    )
}
