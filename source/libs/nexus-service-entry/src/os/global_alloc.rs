// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the `GlobalAlloc` glue — where every allocation of an OS service
//! is routed (ADR-0065). Split out of `lib.rs` under the structure ratchet:
//! `Bump` is the POLICY (the carver over the growth extents, an arena, the central free
//! lists); this is the trait that asks it, in a fixed order:
//!
//! 1. a frame generation the CALLING THREAD opened (`Region::Emit` / `Region::Layout`) —
//!    recycled wholesale two frames later, never freed; another thread's open scope is not
//!    this thread's to allocate in (`crate::scope_owner`);
//! 2. a mapping of its own for a request of `DIRECT_MIN` or more (`crate::grow::direct_len`,
//!    TASK-0111 P0) — no lock, no allocator state but counters;
//! 3. a parked block of the request's size class — first from the calling thread's own
//!    magazine, with no lock taken (TASK-0366 P2, `crate::magazine`), then a batch from the
//!    central lists under the heap's lock — or a parked large block;
//! 4. the carver (`crate::carve`), carving a class-rounded block so it can be reused later;
//!    when the newest extent cannot hold it, the heap grows by one more — the ONLY kernel
//!    call made under the heap's lock. A growth the kernel refuses answers null, after the
//!    `alloc-fail` line, with the lock given up.
//!
//! `dealloc` mirrors it: an arena block is NOT ours to park (its reset would
//! overwrite a list's promise), a direct block's mapping goes back to the kernel at once, a
//! small durable block is claimed in its extent's bitmap — a double free refused, whichever
//! threads are involved — and parked in the calling thread's magazine, a large one returns to
//! the large list, and a growth extent is never given back. `alloc_zeroed` zeroes what it
//! hands out, except a fresh direct block: its pages are the kernel's lazy zero pages.
//!
//! No line is written under the heap's lock, and the process's figures (`mm_stats`) are read
//! only after it is given up.
//!
//! A thread's magazines are the heap words of its control block
//! (`nexus_abi::thread::Tcb`): zero at its start, given back at its end ([`thread_ends`]).
//!
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the rules in `crate::generation` / `crate::freelist` / `crate::magazine` /
//!   `crate::scope_owner` / `crate::extents` / `crate::grow` / `crate::carve` (host, miri);
//!   the wiring by every OS boot, `SELFTEST: heap steady ok`, `SELFTEST: heap 32m ok` and the
//!   `apphost: heap steady` marker

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

use nexus_abi::thread::Tcb;
use nexus_sync::MutexGuard;

use super::{
    log_alloc_corruption, log_alloc_event, log_alloc_failure, log_alloc_zeroed, Bump, ALLOCATOR,
    DIRECT, EXTENTS, SCOPES,
};
use crate::carve::{Source, Why};
use crate::cursor_tripwire;
use crate::generation::Region;
use crate::magazine::Magazines;

/// The kernel as the heap's source of mappings (ADR-0118 D7).
pub(super) struct Kernel;

impl Source for Kernel {
    fn map(&self, len: usize) -> Result<usize, Why> {
        nexus_abi::anon_map(len).map_err(|err| match err {
            nexus_abi::AbiError::OverLimit => Why::Limit,
            nexus_abi::AbiError::OutOfMemory => Why::Pool,
            _ => Why::Table,
        })
    }

    unsafe fn unmap(&self, base: usize, len: usize) -> bool {
        // The kernel's region table is the guard: a range it does not know is refused.
        nexus_abi::anon_unmap(base, len).is_ok()
    }

    fn figures(&self) -> (u64, u64) {
        nexus_abi::mm_stats()
            .map(|stats| (stats.own_charged_bytes, stats.own_limit_bytes))
            .unwrap_or((0, 0))
    }
}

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

/// Bytes the carver carved for class-sized blocks (working-set growth: a class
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

/// The carver's answer for `layout`, the heap's lock given up before anything is said about
/// it — the carve's line, the tripwire, a refusal's line and the process's figures.
fn carve(mut bump: MutexGuard<'_, Bump>, class: bool, layout: Layout, site: &str) -> *mut u8 {
    let before = bump.carver.taken();
    let answer = bump.carve(layout);
    let (after, total) = (bump.carver.taken(), bump.carver.total());
    let regressed = cursor_tripwire::regressed(before, after);
    drop(bump);
    note_carve(class, after - before, layout);
    if let Some(last) = regressed {
        cursor_tripwire::say_regressed(last, before);
    }
    let addr = match answer {
        Ok(addr) => addr,
        Err(refusal) => {
            log_alloc_event(layout.size(), layout.align(), before, 0, after, total, 0);
            // A zero-sized request owns no byte: an aligned address that is none is enough.
            if layout.size() == 0 {
                return layout.align() as *mut u8;
            }
            log_alloc_failure(site, layout, refusal);
            return ptr::null_mut();
        }
    };
    log_alloc_event(layout.size(), layout.align(), before, addr, after, total, addr);
    // Every carve lies inside ONE extent. One that does not means the allocator's own state
    // was overwritten: said, and the process ends before the bytes are used.
    if layout.size() != 0 && !EXTENTS.holds(addr, layout.size()) {
        log_alloc_corruption(addr, layout.size(), EXTENTS.count(), before, after);
        panic!("the heap carved outside its extents");
    }
    addr as *mut u8
}

/// One allocation, routed in the module's order: the block, and whether it is a FRESH direct
/// mapping (zero pages nobody touched).
///
/// # Safety
/// `GlobalAlloc::alloc`'s.
unsafe fn route(layout: Layout, site: &str) -> (*mut u8, bool) {
    ALLOCATOR.ensure_init();
    let tcb = nexus_abi::thread::current();
    // A scope of this thread's own answers first. A thread that has none open — every thread
    // but one, most of the time — learns that from two atomic loads, not from the lock.
    if SCOPES.any(tcb.id()) {
        if let Some(ptr) = ALLOCATOR.inner.lock().arena_alloc(layout, tcb.id()) {
            return (ptr, false);
        }
    }
    // A request this large gets a mapping of its own and gives it back at its free
    // (TASK-0111 P0). No lock: `dealloc` asks the same `direct_len` with the same layout.
    if let Some(len) = crate::grow::direct_len(layout.size(), layout.align()) {
        return match DIRECT.map(&Kernel, len) {
            Ok(addr) => (addr as *mut u8, true),
            Err(refusal) => {
                log_alloc_failure(site, layout, refusal);
                (ptr::null_mut(), false)
            }
        };
    }
    // Durable state: a parked block of this class (or a large one) first; otherwise carve
    // one a list can reuse later (TASK-0077C P3, TASK-0344).
    let (class, layout) = Bump::class_layout(layout);
    let Some(class) = class else {
        let mut bump = ALLOCATOR.inner.lock();
        if let Some(ptr) = bump.reuse_large(layout) {
            return (ptr, false);
        }
        return (carve(bump, false, layout, site), false);
    };
    // SAFETY: the calling thread's block; nothing between here and the returns allocates.
    let mags = unsafe { magazines(tcb.heap_words()) };
    if let Some(addr) = mags.take(&EXTENTS, class) {
        return (addr as *mut u8, false);
    }
    let mut bump = ALLOCATOR.inner.lock();
    // SAFETY: only `dealloc` and a thread's end put blocks on the central lists, each one
    // carved by this allocator for that class and claimed.
    if let Some(addr) = unsafe { mags.refill(&EXTENTS, class, &mut bump.lists) } {
        return (addr as *mut u8, false);
    }
    (carve(bump, true, layout, site), false)
}

pub(super) struct GlobalAllocator;

unsafe impl GlobalAlloc for GlobalAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        unsafe { route(layout, "alloc") }.0
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract.
        let (ptr, fresh) = unsafe { route(layout, "alloc_zeroed") };
        if !ptr.is_null() {
            // Everything this allocator hands out may be REUSED memory, so it is zeroed here
            // — except a fresh direct block, whose lazy pages read zero and stay uncommitted
            // (`crate::carve::zero_unless_fresh`).
            //
            // Task #14 root cause lived here: a debug shim moved ptr/size into s5/s6 around
            // this write WITHOUT declaring the clobber. Depending on register allocation
            // (i.e. on the binary layout), it destroyed live caller values — the wild
            // follow-up stores reset the heap's cursor and overlapped live allocations. Plain
            // write_bytes is all this needs.
            //
            // SAFETY: `ptr` was just handed out for at least `layout.size()` bytes.
            unsafe { crate::carve::zero_unless_fresh(ptr as usize, layout.size(), fresh) };
        }
        log_alloc_zeroed(layout.size(), layout.align(), ptr as usize);
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // A growth extent is never given back. Three things reclaim (ADR-0065, ADR-0118): a
        // frame arena block is reclaimed by its generation's reset — it must NOT be parked on
        // a list, or the list would hand out memory the next reset overwrites; a direct
        // block's mapping goes back to the kernel here; and a durable block goes back to its
        // size class or to the large list, in every service (TASK-0333 6b-3).
        if layout.size() == 0 || Bump::in_arena(ptr as usize) {
            return;
        }
        if let Some(len) = crate::grow::direct_len(layout.size(), layout.align()) {
            // SAFETY: `alloc` mapped exactly `len` bytes at `ptr` for this layout (the same
            // `direct_len`), and the caller is done with them — the `GlobalAlloc` contract. A
            // range the kernel does not know (a double free) is refused there, nothing lost.
            if let Err(why) = unsafe { DIRECT.unmap(&Kernel, ptr as usize, len) } {
                note_refused_free(layout, why);
            }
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
                mags.give(&EXTENTS, class, ptr as usize, cfg!(feature = "frame-arena-poison"))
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

/// A free the class lists or the kernel refused is a bug — the service's (a double free) or the
/// allocator's (a block it carved that the lists do not know): named once per service, counted
/// by the bitmaps and the direct counters after that. Said as a FAIL in the shape the lanes' no-fake-green gate greps for, so a run with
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
        crate::freelist::Refused::Unmapped => b" why=unmapped size=0x",
    };
    debug_write_bytes(why);
    debug_write_hex(layout.size());
    debug_write_bytes(b")\n");
}

#[global_allocator]
static GLOBAL: GlobalAllocator = GlobalAllocator;
