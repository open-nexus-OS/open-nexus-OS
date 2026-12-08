// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the `GlobalAlloc` glue — where every allocation of an OS service
//! is routed (ADR-0065). Split out of `lib.rs` under the structure ratchet:
//! `Bump` is the POLICY (a cursor, an arena, the central free lists); this is the
//! trait that asks it, in a fixed order:
//!
//! 1. a frame generation the CALLING THREAD opened (`Region::Emit` / `Region::Layout`) —
//!    recycled wholesale two frames later, never freed; another thread's open scope is not
//!    this thread's to allocate in (`crate::scope_owner`);
//! 2. a parked block of the request's size class — first from the calling thread's own
//!    magazine, with no lock taken (TASK-0366 P2, `crate::magazine`), then a batch from the
//!    central lists under the heap's lock;
//! 3. the bump, carving a class-rounded block so it can be reused later.
//!
//! `dealloc` mirrors it: an arena block is NOT ours to park (its reset would
//! overwrite a list's promise), a small durable block is claimed in the on-list bitmap — a
//! double free refused, whichever threads are involved — and parked in the calling thread's
//! magazine, and the bump never reclaims. `alloc_zeroed` zeroes what it hands out — only
//! untouched `.bss` from the bump would be zero for free.
//!
//! A thread's magazines are the heap words of its control block
//! (`nexus_abi::thread::Tcb`): zero at its start, given back at its end ([`thread_ends`]).
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rules in `crate::generation` / `crate::freelist` / `crate::magazine` /
//!   `crate::scope_owner` (host, miri); the wiring by every OS boot, `SELFTEST: heap steady ok`
//!   and the `apphost: heap steady` marker

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

use nexus_abi::thread::Tcb;
use nexus_sync::MutexGuard;

use super::{
    log_alloc_corruption, log_alloc_failure, log_alloc_zeroed, Bump, ALLOCATOR, ON_LIST, SCOPES,
};
use crate::cursor_tripwire::check_cursor_monotone;
use crate::generation::Region;
use crate::magazine::Magazines;

/// The magazines kept in a thread's heap words (`Tcb::heap_words`).
///
/// # Safety
/// `words` are the CALLING thread's, and the returned borrow ends before the allocator is
/// entered again on this thread (it never re-enters itself: nothing below allocates).
unsafe fn magazines<'a>(
    words: *mut [usize; nexus_abi::thread::TCB_HEAP_WORDS],
) -> &'a mut Magazines {
    // A thread's magazines fit the heap words its control block keeps for them.
    const { assert!(crate::magazine::WORDS <= nexus_abi::thread::TCB_HEAP_WORDS) };
    // SAFETY: the heap words are their thread's alone — only the running thread reaches its
    // own block — they are `usize`-aligned, at least `magazine::WORDS` long (asserted above),
    // and all-zero (a block's state at its thread's start) is the empty magazines.
    unsafe { &mut *words.cast::<Magazines>() }
}

/// Bytes the bump carved for class-sized blocks (working-set growth: a class
/// whose lists were empty) and for everything else (large or over-aligned) —
/// so the probe can say WHICH kind of growth a moving base heap is.
static CLASS_CARVED: AtomicUsize = AtomicUsize::new(0);
static LARGE_CARVED: AtomicUsize = AtomicUsize::new(0);

/// Frame generations opened since boot. Non-zero means the base heap is
/// expected to be STEADY, so every further carve is worth one line — and the
/// count places that carve on the frame axis the probe reports in.
static GENERATIONS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn note_generation() {
    GENERATIONS.fetch_add(1, Ordering::Relaxed);
}

pub(super) fn generation_count() -> usize {
    GENERATIONS.load(Ordering::Relaxed)
}

fn note_carve(class: bool, bytes: usize, layout: Layout) {
    if class {
        CLASS_CARVED.fetch_add(bytes, Ordering::Relaxed);
    } else {
        LARGE_CARVED.fetch_add(bytes, Ordering::Relaxed);
    }
    // A carve AFTER the first frame is the base heap growing in a session —
    // rare by construction once durable state frees, and exactly what a
    // reader chasing a slow leak needs: the size and alignment, alloc-free.
    let generation = GENERATIONS.load(Ordering::Relaxed);
    if bytes != 0 && generation != 0 {
        use crate::debug_write::{debug_write_byte, debug_write_bytes, debug_write_hex};
        debug_write_bytes(b"alloc-carve gen=0x");
        debug_write_hex(generation);
        debug_write_bytes(b" svc=");
        crate::debug_write::debug_write_str(super::service_name());
        debug_write_bytes(b" size=0x");
        debug_write_hex(layout.size());
        debug_write_bytes(b" align=0x");
        debug_write_hex(layout.align());
        debug_write_bytes(if class { b" class=1" } else { b" class=0" });
        debug_write_byte(b'\n');
    }
}

/// `(class_bytes, large_bytes)` carved from the bump since boot.
pub fn carve_stats() -> (usize, usize) {
    (CLASS_CARVED.load(Ordering::Relaxed), LARGE_CARVED.load(Ordering::Relaxed))
}

/// Blocks parked in the CALLING thread's magazines — its part of what
/// `frame_arena::free_list_stats` reports as reclaimable.
pub(super) fn parked_here() -> usize {
    // SAFETY: the calling thread's block; the borrow ends with this expression.
    unsafe { magazines(nexus_abi::thread::current().heap_words()) }.held()
}

/// A thread ends (`nexus_abi::thread::exit`, registered at the heap's start): what it parked
/// goes back to the central lists — the next thread's — and a frame generation it left open is
/// abandoned, its region free for whoever opens it next.
pub(super) fn thread_ends(tcb: &Tcb) {
    let me = tcb.id();
    let mut bump = ALLOCATOR.inner.lock();
    // SAFETY: `exit` runs the hook on the ending thread with its own block; every block in
    // its magazines was claimed by `dealloc` or brought by a refill.
    unsafe { magazines(tcb.heap_words()).spill_all(&mut bump.lists) };
    for region in [Region::Emit, Region::Layout] {
        if SCOPES.holds(region, me) {
            bump.gens[region.index()].abandon();
            let _ = SCOPES.end(region, me);
        }
    }
}

/// The bump's answer for `layout`, the heap's lock given up before anything is said about it.
fn carve(mut bump: MutexGuard<'_, Bump>, class: bool, layout: Layout, site: &str) -> *mut u8 {
    let (heap_start, heap_end, cur_before) = (bump.start, bump.end, bump.current);
    let mut ptr = bump.alloc(layout);
    let cur_after = bump.current;
    note_carve(class, cur_after - cur_before, layout);
    if ptr.is_null() && layout.size() == 0 {
        ptr = cur_after as *mut u8;
    }
    drop(bump);
    check_cursor_monotone(cur_after);
    if ptr.is_null() {
        log_alloc_failure(
            site,
            layout.size(),
            layout.align(),
            heap_start,
            heap_end,
            cur_before,
            cur_after,
        );
        return ptr;
    }
    let addr = ptr as usize;
    if addr < heap_start || addr.checked_add(layout.size()).is_none_or(|end| end > heap_end) {
        log_alloc_corruption(addr, layout.size(), heap_start, heap_end, cur_before, cur_after);
        panic!("the bump carved outside the heap");
    }
    ptr
}

/// One allocation, routed in the module's order.
///
/// # Safety
/// `GlobalAlloc::alloc`'s.
unsafe fn route(layout: Layout, site: &str) -> *mut u8 {
    ALLOCATOR.ensure_init();
    let tcb = nexus_abi::thread::current();
    // A scope of this thread's own answers first. A thread that has none open — every thread
    // but one, most of the time — learns that from two atomic loads, not from the lock.
    if SCOPES.any(tcb.id()) {
        if let Some(ptr) = ALLOCATOR.inner.lock().arena_alloc(layout, tcb.id()) {
            return ptr;
        }
    }
    // Durable state: a parked block of this class (or a large one) first; otherwise carve
    // one a list can reuse later (TASK-0077C P3, TASK-0344).
    let (class, layout) = Bump::class_layout(layout);
    let Some(class) = class else {
        let mut bump = ALLOCATOR.inner.lock();
        if let Some(ptr) = bump.reuse_large(layout) {
            return ptr;
        }
        return carve(bump, false, layout, site);
    };
    // SAFETY: the calling thread's block; nothing between here and the returns allocates.
    let mags = unsafe { magazines(tcb.heap_words()) };
    if let Some(addr) = mags.take(&ON_LIST, class) {
        return addr as *mut u8;
    }
    let mut bump = ALLOCATOR.inner.lock();
    // SAFETY: only `dealloc` and a thread's end put blocks on the central lists, each one
    // carved by this allocator for that class and claimed.
    if let Some(addr) = unsafe { mags.refill(&ON_LIST, class, &mut bump.lists) } {
        return addr as *mut u8;
    }
    carve(bump, true, layout, site)
}

pub(super) struct GlobalAllocator;

unsafe impl GlobalAlloc for GlobalAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        unsafe { route(layout, "alloc") }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        let ptr = unsafe { route(layout, "alloc_zeroed") };
        if !ptr.is_null() {
            // Everything this allocator hands out may be REUSED memory — the arena's frame
            // from two frames ago, a freed block's old bytes or its poison — so it is zeroed
            // here, a fresh carve included.
            //
            // Task #14 root cause lived here: a debug shim moved ptr/size into s5/s6 around
            // this write WITHOUT declaring the clobber. Depending on register allocation
            // (i.e. on the binary layout), it destroyed live caller values — the wild
            // follow-up stores reset the bump cursor and overlapped live allocations. Plain
            // write_bytes is all this needs.
            //
            // SAFETY: `ptr` was just handed out for at least `layout.size()` bytes.
            unsafe { ptr::write_bytes(ptr, 0, layout.size()) };
        }
        log_alloc_zeroed(layout.size(), layout.align(), ptr as usize);
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // The bump never reclaims. Two things do (ADR-0065): a frame
        // arena block is reclaimed by its generation's reset — it must
        // NOT be parked on a list, or the list would hand out memory the
        // next reset overwrites — and a durable block goes back to its
        // size class or to the large list, in every service (TASK-0333 6b-3).
        if layout.size() == 0 || Bump::in_arena(ptr as usize) {
            return;
        }
        if let Some(class) = crate::freelist::class_for(layout.size(), layout.align()) {
            ALLOCATOR.ensure_init();
            // SAFETY: the calling thread's block; nothing below allocates.
            let mags = unsafe { magazines(nexus_abi::thread::current().heap_words()) };
            // SAFETY: `ptr` was carved by `alloc` for exactly this class (same `class_for`,
            // same rounding), and the caller is done with it — the `GlobalAlloc` contract;
            // a block that is not handed out is refused without a byte written.
            let parked = unsafe {
                mags.give(&ON_LIST, class, ptr as usize, cfg!(feature = "frame-arena-poison"))
            };
            match parked {
                Ok(false) => {}
                // The free that filled the magazine gives half to the central lists.
                // SAFETY: the magazine holds only this allocator's claimed blocks.
                Ok(true) => unsafe { mags.spill(class, &mut ALLOCATOR.inner.lock().lists) },
                Err(why) => note_refused_free(layout, why),
            }
        } else if let Some(size) = crate::large::large_size(layout.size(), layout.align()) {
            ALLOCATOR.ensure_init();
            // A large block — a spilled frame's among them — returns to the
            // large list (TASK-0344). With the poison it is filled first, so a
            // use-after-free fails as loudly as a use-after-reset.
            if cfg!(feature = "frame-arena-poison") {
                // SAFETY: `ptr` was handed out for exactly `size` bytes (same
                // `large_size` rounding on both paths) and the caller is done
                // with it — the `GlobalAlloc` contract.
                unsafe { ptr::write_bytes(ptr, 0xDE, size) };
            }
            // A refused (double) or dropped (no slot) free is counted by the
            // list and shown by the probe; nothing else to do in a `dealloc`.
            let _ = ALLOCATOR.inner.lock().large.park(ptr as usize, size);
        }
    }
}

/// A free the class lists refused is a bug — the service's (a double free) or the allocator's (a
/// block it carved that the lists do not know): named once per service, counted by the bitmap
/// after that. Said as a FAIL in the shape the lanes' no-fake-green gate greps for, so a run with
/// one is red without a script knowing this line (QEMU 6b-3: fourteen services refused every
/// free, the lanes green, because the line was not one).
fn note_refused_free(layout: Layout, why: crate::freelist::Refused) {
    static SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if SAID.swap(true, Ordering::Relaxed) {
        return;
    }
    use crate::debug_write::{debug_write_bytes, debug_write_hex};
    debug_write_bytes(b"SELFTEST: alloc free refused FAIL (svc=");
    crate::debug_write::debug_write_str(super::service_name());
    let why: &[u8] = match why {
        crate::freelist::Refused::Twice => b" why=twice size=0x",
        crate::freelist::Refused::Foreign => b" why=foreign size=0x",
    };
    debug_write_bytes(why);
    debug_write_hex(layout.size());
    debug_write_bytes(b")\n");
}

#[global_allocator]
static GLOBAL: GlobalAllocator = GlobalAllocator;
