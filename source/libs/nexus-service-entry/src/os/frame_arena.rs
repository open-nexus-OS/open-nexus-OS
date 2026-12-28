// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the frame arena's SCOPE API — what a service calls to run a frame
//! phase inside a generation (ADR-0065, TASK-0077C). Split out of `lib.rs`
//! under the structure ratchet: this is a facility built ON the allocator, not
//! the allocator, and the seam is the `ALLOCATOR` static it borrows.
//!
//! The rule it implements lives in `crate::generation` (host-proven); the
//! memory lives in the parent module. This file is the guard, the close and the
//! abandon for a guard someone else owns (a failed frame is discarded, never
//! kept — TASK-0344), the poison tripwire, and the probe's read side — the heap's own
//! figures among them ([`heap_stats`], TASK-0111 P0).
//!
//! A scope belongs to the THREAD that opened it (TASK-0366 P2, `crate::scope_owner`): only
//! that thread's allocations are placed in it, and only that thread closes or abandons it. A
//! thread that asks for a region whose scope is another thread's gets a guard that changes
//! nothing — its frame is built on the base heap.
//!
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `apphost: frame arena` / `heap steady` markers (visible lane);
//!   the rules in `crate::generation`'s and `crate::scope_owner`'s unit tests

use core::marker::PhantomData;

use super::{Region, ALLOCATOR, ARENA_SIZE, DIRECT, EXTENTS, SCOPES};

/// The calling thread's id — what a scope's owner is named by.
fn me() -> u32 {
    nexus_abi::thread::current().id()
}

/// A frame generation, open until this guard ends (ADR-0065).
///
/// While it lives, allocations come from the arena instead of the base
/// heap, and the generation opened two frames ago is reset. A guard rather
/// than an open/close pair on purpose: a scope left open by an early return
/// would put a later store write into memory that is about to be reused,
/// and that is the one hazard this design has.
///
/// [`FrameGeneration::complete`] keeps the frame; a guard DROPPED unfinished —
/// the early return of a frame that failed — abandons it, so the last frame
/// that completed stays the retained one (TASK-0344).
///
/// A service that did not enable `frame-arena`, or one whose arena is not
/// armed, gets a guard that changes nothing — and so does a thread that asks for a region
/// whose scope ANOTHER thread has open. The guard stays on the thread that made it.
#[must_use = "a dropped guard abandons its generation; `complete()` keeps the frame"]
pub struct FrameGeneration {
    region: Region,
    /// A scope belongs to its thread: the guard does not travel.
    _on_its_thread: PhantomData<*const ()>,
}

impl FrameGeneration {
    /// The frame is built: the generation ends with it kept.
    pub fn complete(self) {
        close_frame_generation(self.region);
        core::mem::forget(self);
    }
}

/// Opens the next frame generation for `region`. See [`FrameGeneration`].
///
/// With `frame-arena-poison` the bytes the reset gave up are filled with
/// `0xDE` first — the tripwire that turns "nothing outlives its
/// generation" from a promise into a boot-time detector: a stale reader
/// sees a length or a pointer of `0xDEDE…` and fails at once, instead of
/// quietly reading the frame from two frames ago. It costs one memset of
/// the USED bytes (~48-78 KiB measured), not of the whole half.
pub fn frame_generation(region: Region) -> FrameGeneration {
    ALLOCATOR.ensure_init();
    let guard = FrameGeneration { region, _on_its_thread: PhantomData };
    // No arena, or the region's scope is another thread's: nothing opens, and the close or
    // abandon of this guard finds no scope of the caller's to end.
    if ARENA_SIZE == 0 || !SCOPES.open(region, me()) {
        return guard;
    }
    let reset = ALLOCATOR.inner.lock().gens[region.index()].open();
    super::global_alloc::note_generation();
    #[cfg(feature = "frame-arena-poison")]
    if reset.1 != 0 {
        // SAFETY: the range is the half this allocator owns and just
        // reset; by the invariant nothing references it any more.
        unsafe { core::ptr::write_bytes(reset.0 as *mut u8, 0xDE, reset.1) };
    }
    #[cfg(not(feature = "frame-arena-poison"))]
    let _ = reset;
    guard
}

impl Drop for FrameGeneration {
    /// Dropped without [`FrameGeneration::complete`]: the frame failed.
    fn drop(&mut self) {
        abandon_frame_generation(self.region);
    }
}

/// Closes a generation opened with [`frame_generation`] whose guard was
/// deliberately leaked, keeping its frame — the shape a caller needs when the
/// guard's lifetime is owned by someone else's type (the DSL runtime's
/// `FrameScopeGuard`).
///
/// The calling thread's scope only: a region whose scope is another thread's, or closed,
/// stays as it is.
pub fn close_frame_generation(region: Region) {
    let me = me();
    let mut bump = ALLOCATOR.inner.lock();
    if SCOPES.holds(region, me) {
        bump.gens[region.index()].close();
        let _ = SCOPES.end(region, me);
    }
}

/// Abandons a generation opened with [`frame_generation`] whose guard was
/// leaked: its frame failed and is discarded, the next one reuses its half
/// (`Generations::abandon`).
/// The calling thread's scope only, as [`close_frame_generation`].
pub fn abandon_frame_generation(region: Region) {
    let me = me();
    let mut bump = ALLOCATOR.inner.lock();
    if SCOPES.holds(region, me) {
        bump.gens[region.index()].abandon();
        let _ = SCOPES.end(region, me);
    }
}

/// Frames abandoned since boot, across both regions — `0` while no frame
/// ever failed.
pub fn abandoned_frames() -> usize {
    ALLOCATOR.ensure_init();
    let bump = ALLOCATOR.inner.lock();
    bump.gens.iter().map(crate::generation::Generations::abandoned).sum()
}

/// Arena introspection for the budget probe: `(peak_bytes, spilled, size)`.
///
/// `spilled` is the one that matters: it means a frame did not fit and the
/// base heap served the remainder — the leak this arena exists to end,
/// still happening. The gate asserts it is false.
pub fn arena_stats() -> (usize, bool, usize) {
    ALLOCATOR.ensure_init();
    let bump = ALLOCATOR.inner.lock();
    let peak = bump.gens.iter().map(crate::generation::Generations::peak).sum();
    let spilled = bump.gens.iter().any(crate::generation::Generations::spilled);
    (peak, spilled, ARENA_SIZE)
}

/// Blocks parked for reuse — on the central free lists and in the calling thread's own
/// magazines; reclaimable memory the probe reports beside the arena's numbers — and the frees
/// the heap refused (a double free, a block in none of its extents, or a direct block the
/// kernel does not know; TASK-0333 6b-3, TASK-0111 P0).
pub fn free_list_stats() -> (usize, usize) {
    ALLOCATOR.ensure_init();
    let parked = super::global_alloc::parked_here();
    let bump = ALLOCATOR.inner.lock();
    (bump.lists.free_blocks() + parked, EXTENTS.refused() + DIRECT.refused_frees())
}

/// What the heap holds and where it came from (TASK-0111 P0, ADR-0118).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapStats {
    /// Growth extents: extent 0 (`.bss`) and every one the heap mapped since.
    pub extents: usize,
    /// Bytes the heap holds now: every growth extent plus the live direct mappings.
    pub mapped: usize,
    /// Bytes carved off the growth extents since boot (monotone).
    pub carved: usize,
    /// Bytes of the direct mappings alive now.
    pub direct_live: usize,
    /// Direct mappings made since boot — steady on a desktop at rest: no frame maps one.
    pub direct_maps: usize,
    /// Growths and direct mappings the kernel (or the extent table) refused.
    pub refused: usize,
}

/// The heap's extents and mappings, for proofs and probes.
pub fn heap_stats() -> HeapStats {
    ALLOCATOR.ensure_init();
    let (total, carved, refused) = {
        let bump = ALLOCATOR.inner.lock();
        (bump.carver.total(), bump.carver.taken(), bump.carver.refused())
    };
    let direct_live = DIRECT.live();
    HeapStats {
        extents: EXTENTS.count(),
        mapped: total + direct_live,
        carved,
        direct_live,
        direct_maps: DIRECT.maps(),
        refused: refused + DIRECT.refused(),
    }
}

/// The large list (TASK-0344): `(blocks, bytes)` free on it, and the frees it
/// lost (no slot) or refused (a double free).
pub fn large_list_stats() -> (usize, usize, usize) {
    ALLOCATOR.ensure_init();
    let bump = ALLOCATOR.inner.lock();
    let (blocks, bytes) = bump.large.free();
    (blocks, bytes, bump.large.lost())
}

/// Generations opened since boot, across both regions — the clock the carve
/// diagnostic and the probe share, so a carve can be placed on the frame axis.
pub fn generation_count() -> usize {
    super::global_alloc::generation_count()
}
