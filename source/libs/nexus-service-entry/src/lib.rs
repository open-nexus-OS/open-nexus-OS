// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg_attr(not(test), no_std)]
#![cfg_attr(
    all(nexus_env = "os", target_arch = "riscv64", target_os = "none"),
    feature(alloc_error_handler)
)]
#![deny(clippy::all, missing_docs)]

//! CONTEXT: Shared userspace entry glue for no_std services
//! OWNERS: @runtime
//! PUBLIC API: `declare_entry!` macro for OS builds
//! DEPENDS_ON: nexus-abi, nexus-sync
//! INVARIANTS: Provides deterministic panic/log handling and the service heap — 1 MiB of
//!   `.bss` that grows by mapped extents with its use (ADR-0118), freed by size class
//! ADR: docs/adr/0017-service-architecture.md

// The arena RULE, kept free of the allocator so it can be proven on the host
// (ADR-0065). Under `nexus_env="os"` the `GlobalAlloc` glue below consumes it;
// on the host only the unit tests do — hence the cfg-conditional allow, in the
// shape this tree already uses for host-tested SSOT logic
// (`windowd/src/interaction.rs`). Never a blanket allow.
#[cfg_attr(not(any(test, nexus_env = "os")), allow(dead_code))]
mod generation;
// The durable-state half of ADR-0065 — every service's since TASK-0333 6b-3 (no
// heap is a bump that never frees): the size classes and the large blocks.
// Compiled where the OS allocator consumes it and in the tests (cfg-gate, never allow).
#[cfg(any(test, all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod freelist;
#[cfg(any(test, all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod large;
// TASK-0366 P2: the heap scales with the harts — a thread's own magazines of class blocks, and
// an arena scope that belongs to the thread that opened it.
#[cfg(any(test, all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod magazine;
#[cfg(any(test, all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod scope_owner;
// TASK-0111 P0 (ADR-0118): the heap grows with its use — a table of extents with a bitmap
// each, the rule its growth follows, and the carver that asks the kernel for the next one.
#[cfg(any(test, all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod carve;
#[cfg(any(test, all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod extents;
#[cfg(any(test, all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod grow;

mod cursor_tripwire;
mod debug_write;

/// The frame arena's bytes (ADR-0065) in a service that enables `frame-arena`: both regions,
/// both halves. It sits in `.bss`, which exec reserves and the first touch commits (ADR-0077),
/// so it is sized for the LARGEST frame rather than a usual one — a frame that does not fit
/// spills onto the base heap (`SELFTEST: frame arena spill FAIL`, TASK-0333 6b-2).
pub const FRAME_ARENA_BYTES: usize = 4 * 1024 * 1024;

/// What one frame phase (emit, layout) may hold before it spills: one half of one region.
pub const FRAME_ARENA_HALF: usize = FRAME_ARENA_BYTES / generation::Region::COUNT / 2;

/// Declares the `_start` entry point for OS builds, delegating to `bootstrap`.
///
/// Services should expose an `fn os_entry() -> Result<(), E>` and invoke this macro:
///
/// ```ignore
/// #![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]
/// nexus_service_entry::declare_entry!(crate::os_entry);
/// ```
///
/// For non-OS builds the macro expands to nothing.
#[macro_export]
macro_rules! declare_entry {
    ($path:path) => {
        #[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
        #[no_mangle]
        #[link_section = ".text._start"]
        pub extern "C" fn _start() -> ! {
            unsafe { $crate::init_global_pointer() };
            unsafe { $crate::write_boot_marker(b'U') };
            $crate::os::set_service_name(env!("CARGO_PKG_NAME"));
            $crate::os::bootstrap(|| $path())
        }
    };
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
#[inline(always)]
/// Initializes the RISC-V `gp` register so small-data accesses work before Rust runs.
///
/// # Safety
/// Called once, first thing in `_start`, before any code that reads through `gp`.
pub unsafe fn init_global_pointer() {
    core::arch::asm!(
        ".option push",
        ".option norelax",
        "lla gp, __global_pointer$",
        ".option pop",
        options(nomem, nostack)
    );
}

/// True when the build opted into verbose logging via `INIT_LITE_LOG_TOPICS=trace|verbose`.
/// Compile-time string; used to gate developer-only output that must stay off by default.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub(crate) fn verbose_build() -> bool {
    option_env!("INIT_LITE_LOG_TOPICS")
        .map(|spec| {
            spec.split(',').any(|token| {
                let token = token.trim();
                token.eq_ignore_ascii_case("trace") || token.eq_ignore_ascii_case("verbose")
            })
        })
        .unwrap_or(false)
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
#[inline(always)]
/// Emits a single pre-allocator proof-of-life marker to the debug UART. These raw bytes have
/// no newline and would fuse with the next line, so they are gated to verbose builds only —
/// a normal boot stays clean; a debug build (`INIT_LITE_LOG_TOPICS=trace`) restores them.
///
/// # Safety
/// None beyond a running task: it writes one byte to the debug UART. `unsafe` for the entry
/// macro's sake, which calls it before the allocator exists.
pub unsafe fn write_boot_marker(byte: u8) {
    if verbose_build() {
        let _ = nexus_abi::debug_putc(byte);
    }
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub use os::{ready, stage};

/// Host builds: no control channel exists, so the readiness announce is a no-op and the
/// marker is not printed (host services log through their own std paths). The error type is
/// a host-only placeholder so call sites keep one `?`-able shape on both targets.
#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostReadyError;

/// Host counterpart of [`os::ready`]: nothing to announce, always `Ok(())`.
#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
pub fn ready(_marker: &str) -> core::result::Result<(), HostReadyError> {
    Ok(())
}

/// Host counterpart of [`os::stage`]: there is no control channel to report a boot stage on,
/// so the report is dropped. Stages exist only in a real boot (ADR-0062).
#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
pub fn stage(_stage: nexus_service_topology::Stage) {}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
/// OS-specific entry glue providing allocator, panic, and bootstrap helpers.
pub mod os {
    extern crate alloc;

    use core::alloc::Layout;
    use core::any::type_name;
    use core::panic::PanicInfo;
    use core::slice;
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use crate::debug_write::{
        debug_write_byte, debug_write_bytes, debug_write_dec, debug_write_hex, debug_write_str,
    };
    pub use crate::generation::Region;
    use nexus_abi::exit;
    #[cfg(feature = "alloc-log")]
    use nexus_log;
    use nexus_sync::Mutex;

    /// Result type expected from service OS entry functions.
    pub type ServiceResult<E> = core::result::Result<(), E>;

    // ONE heap for every service, and it grows with its use (TASK-0111 P0, ADR-0118). It
    // starts as extent 0 — `FIRST_EXTENT` (1 MiB) of `.bss`, so the allocator exists before any
    // kernel call and a service that stays under it never asks for memory — and every request
    // that does not fit maps one more extent (`crate::carve`; the heap doubles, `crate::grow`).
    // A request of 1 MiB or more gets a mapping of its own and gives it back at its free.
    // Nothing here is a ceiling: what bounds a process is its memory limit, a fact of its
    // birth the kernel enforces where an object is created (RFC-0100 §3), and an allocation
    // the limit refuses fails by name (`alloc-fail svc= … why=limit`). The one 64 MiB `.bss`
    // region this replaces (TASK-0352 P8, ADR-0093) was itself the end of a history of
    // per-service `heap-*` ceilings; ADR-0065 (frame output in the generation arena, durable
    // state freed by size class; `apphost: heap steady`) and 6b-3 (every service frees) are
    // what keep a session's working set bounded.
    use crate::extents::{words_for, Extents};
    use crate::grow::FIRST_EXTENT;

    /// Extent 0's bytes. A byte array: it may start off the block grid, which the extent
    /// table and the carver both allow for.
    static mut FIRST: [u8; FIRST_EXTENT] = [0; FIRST_EXTENT];

    /// Extent 0's bitmap (8 KiB; a mapped extent carries its own in its first bytes).
    static FIRST_BITS: [core::sync::atomic::AtomicU64; words_for(FIRST_EXTENT)] =
        [const { core::sync::atomic::AtomicU64::new(0) }; words_for(FIRST_EXTENT)];

    /// The heap's growth extents and their bitmaps (TASK-0366 P2, TASK-0111 P0) — atomic,
    /// read outside the heap's lock: a free finds its block's extent and claims its bit, so
    /// a double free is refused whichever threads are involved.
    static EXTENTS: Extents = Extents::empty();

    /// The mappings requests of `DIRECT_MIN` or more get for themselves — counters only.
    static DIRECT: crate::carve::Direct = crate::carve::Direct::new();

    /// The frame arena (ADR-0065), OPT-IN per service: a service that does not
    /// enable `frame-arena` does not get the array, so its image and its .bss
    /// are unchanged to the byte. Only a service that rebuilds and discards a
    /// frame on every interaction needs it, and today that is the app-host.
    ///
    /// [`crate::FRAME_ARENA_BYTES`]: reserved, committed page by page as frames
    /// touch it (ADR-0077). The 1 MiB of TASK-0077C (256 KiB halves) held every
    /// frame but the chat's (469 544 B of layout, 296 368 B of scene); the
    /// recorded costs are held against [`crate::FRAME_ARENA_HALF`] on the host
    /// (`tests/dsl_apps_conformance/tests/frame_arena_budget.rs`).
    #[cfg(feature = "frame-arena")]
    const ARENA_SIZE: usize = crate::FRAME_ARENA_BYTES;
    #[cfg(not(feature = "frame-arena"))]
    const ARENA_SIZE: usize = 0;
    static mut ARENA: [u8; ARENA_SIZE] = [0; ARENA_SIZE];

    struct Bump {
        /// The cursor over the newest growth extent; asks the kernel for the next one.
        carver: crate::carve::Carver<global_alloc::Kernel>,
        /// The frame arena, ONE PAIR PER REGION (TASK-0077C P2b): emit and
        /// layout reset on their own schedules. Empty and inert unless a
        /// service opts in AND opens a scope; `place()` then answers
        /// `BaseHeap` and nothing changes.
        gens: [crate::generation::Generations; crate::generation::Region::COUNT],
        /// Size-class free lists for DURABLE state (ADR-0065, TASK-0077C P3) —
        /// every service's (TASK-0333 6b-3). The central ones: a thread's magazine
        /// (`crate::magazine`) refills from them and spills to them under this lock.
        lists: crate::freelist::Central,
        /// Freed blocks above the largest class (TASK-0344) — a frame's spill
        /// among them, which otherwise never came back.
        large: crate::large::LargeList,
    }

    /// The thread each arena region's open scope belongs to (TASK-0366 P2): only its
    /// allocations are placed there.
    static SCOPES: crate::scope_owner::ScopeOwners = crate::scope_owner::ScopeOwners::none();

    impl Bump {
        const fn empty() -> Self {
            Self {
                carver: crate::carve::Carver::new(global_alloc::Kernel),
                gens: [crate::generation::Generations::empty(); crate::generation::Region::COUNT],
                lists: crate::freelist::Central::empty(),
                large: crate::large::LargeList::empty(),
            }
        }

        /// The heap's start, ONCE (the caller holds the lock and has seen `ready` false):
        /// extent 0 and the arena's split. No kernel call. Extent 0's `(base, end)`.
        fn init(&mut self) -> (usize, usize) {
            let base = core::ptr::addr_of_mut!(FIRST) as usize;
            // SAFETY: under the heap's lock, once — this is the table's writer; `FIRST_BITS`
            // is a zero static of `words_for(FIRST_EXTENT)` words nothing else names; `FIRST`
            // is this heap's alone and lives as long as the process.
            let registered = unsafe {
                self.carver.first(&EXTENTS, base, FIRST_EXTENT, FIRST_BITS.as_ptr().cast_mut())
            };
            // Slot 0 of an empty table: never refused. (Were it, the carver starts without an
            // extent and its first request maps one.)
            let _ = registered;
            // Split the region evenly between the phases.
            let per = ARENA_SIZE / crate::generation::Region::COUNT;
            let arena = core::ptr::addr_of_mut!(ARENA) as usize;
            for (i, pair) in self.gens.iter_mut().enumerate() {
                pair.init(arena + i * per, per);
            }
            (base, base + FIRST_EXTENT)
        }

        /// Whether `addr` lies in the frame arena — such a block is reclaimed by
        /// its generation's reset and must never be pushed onto a free list.
        fn in_arena(addr: usize) -> bool {
            let base = core::ptr::addr_of!(ARENA) as usize;
            ARENA_SIZE != 0 && addr >= base && addr < base + ARENA_SIZE
        }

        /// The class-rounded layout a small request is carved with, so the
        /// block can serve ANY later request of its class (`crate::freelist`);
        /// a large one is carved on the large list's granule, so its free names
        /// exactly the bytes it was handed (`crate::large`).
        fn class_layout(layout: Layout) -> (Option<usize>, Layout) {
            match crate::freelist::class_for(layout.size(), layout.align()) {
                Some(class) => (
                    Some(class),
                    // SAFETY: every class size is a non-zero multiple of the
                    // (power-of-two) block alignment.
                    unsafe {
                        Layout::from_size_align_unchecked(
                            crate::freelist::CLASS_SIZES[class],
                            crate::freelist::BLOCK_ALIGN,
                        )
                    },
                ),
                None => match crate::large::large_size(layout.size(), layout.align())
                    .and_then(|size| Layout::from_size_align(size, crate::large::LARGE_ALIGN).ok())
                {
                    Some(rounded) => (None, rounded),
                    None => (None, layout),
                },
            }
        }

        /// A block the large list can hand back for this (granule-rounded) layout, if one
        /// is parked. (A class block comes from the caller's magazine or the central lists —
        /// `global_alloc.rs`.)
        fn reuse_large(&mut self, layout: Layout) -> Option<*mut u8> {
            if layout.align() > crate::large::LARGE_ALIGN {
                return None;
            }
            self.large.take(layout.size()).map(|addr| addr as *mut u8)
        }

        /// The arena's answer for this layout of thread `me`, or `None` when the base heap
        /// below should serve it: no scope of ITS OWN is open (another thread's scope is not
        /// its to allocate in — `crate::scope_owner`), no arena, or a spill.
        fn arena_alloc(&mut self, layout: Layout, me: u32) -> Option<*mut u8> {
            match SCOPES.place(&mut self.gens, me, layout.size(), layout.align()) {
                crate::generation::Place::Arena(addr) => Some(addr as *mut u8),
                crate::generation::Place::BaseHeap => None,
            }
        }

        /// A fresh block for `layout` off the newest extent — or off a new one, the only
        /// thing this lock is ever held across a kernel call for (`crate::carve`).
        fn carve(&mut self, layout: Layout) -> Result<usize, crate::carve::Refusal> {
            self.carver.carve(&EXTENTS, &mut self.large, layout.size(), layout.align())
        }
    }

    struct LockedBump {
        /// The process's `Mutex`, not a spin lock: a holder that is preempted stalls no hart,
        /// and its word names it — the kernel lets it run with a waiter's time right
        /// (RFC-0124 §3).
        inner: Mutex<Bump>,
        ready: AtomicBool,
    }

    impl LockedBump {
        const fn new() -> Self {
            Self { inner: Mutex::new(Bump::empty()), ready: AtomicBool::new(false) }
        }

        fn ensure_init(&self) {
            if !self.ready.load(Ordering::Acquire) {
                let mut bump = self.inner.lock();
                let mut first = None;
                if !self.ready.load(Ordering::Relaxed) {
                    first = Some(bump.init());
                    // A thread that ends gives its parked blocks back and abandons a scope
                    // it left open (TASK-0366 P2).
                    nexus_abi::thread::at_exit(global_alloc::thread_ends);
                    self.ready.store(true, Ordering::Release);
                }
                drop(bump);
                // Said with the lock given up: no line is written under it.
                if let Some((base, end)) = first {
                    log_alloc_init(base, end);
                }
            }
        }
    }

    static ALLOCATOR: LockedBump = LockedBump::new();
    mod frame_arena;
    pub use frame_arena::{
        abandon_frame_generation, abandoned_frames, arena_stats, close_frame_generation,
        frame_generation, free_list_stats, generation_count, heap_stats, large_list_stats,
        FrameGeneration, HeapStats,
    };
    pub use global_alloc::carve_stats;

    /// Heap introspection for proofs: `(0, taken, mapped)`. `taken` is the bytes carved off
    /// the growth extents plus the bytes ever mapped directly — it only rises, so a caller
    /// that subtracts two readings measures what the heap took in between. `mapped` is what
    /// the heap holds now: every growth extent plus the live direct mappings
    /// ([`heap_stats`] has the parts).
    pub fn heap_cursor() -> (usize, usize, usize) {
        let stats = heap_stats();
        (0, stats.carved + DIRECT.ever(), stats.mapped)
    }
    static ALLOC_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
    static ALLOC_ZERO_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
    const ALLOC_LOG_LIMIT: usize = 128;
    const ALLOC_ZERO_LOG_LIMIT: usize = 64;
    static SERVICE_NAME_PTR: AtomicUsize = AtomicUsize::new(0);
    static SERVICE_NAME_LEN: AtomicUsize = AtomicUsize::new(0);

    mod global_alloc;

    #[alloc_error_handler]
    fn alloc_error(layout: Layout) -> ! {
        debug_write_bytes(b"alloc_error svc=");
        debug_write_str(service_name());
        debug_write_bytes(b" size=0x");
        debug_write_hex(layout.size());
        debug_write_bytes(b" align=0x");
        debug_write_hex(layout.align());
        debug_write_byte(b'\n');
        // -12: out of memory, so the launcher's crash record can say so (ADR-0118 D6).
        exit(-12)
    }

    #[panic_handler]
    fn panic(info: &PanicInfo) -> ! {
        debug_write_bytes(b"panic svc=");
        debug_write_str(service_name());
        if let Some(location) = info.location() {
            debug_write_bytes(b" file=");
            debug_write_str(location.file());
            debug_write_bytes(b" line=");
            debug_write_dec(location.line() as u64);
            debug_write_bytes(b" col=");
            debug_write_dec(location.column() as u64);
        }
        debug_write_byte(b'\n');
        exit(-1)
    }

    mod ready;
    pub use ready::{ready, stage, wait_for_stage};

    /// Bootstraps the service entrypoint and terminates the task upon completion.
    pub fn bootstrap<E, F>(entry: F) -> !
    where
        F: FnOnce() -> ServiceResult<E>,
    {
        unsafe { super::write_boot_marker(b'B') };
        ALLOCATOR.ensure_init();
        configure_verbosity_from_env();
        // Verdict folding: ask the kernel (single fw_cfg-derived source) whether this is an
        // interactive boot. If so, a service's routine markers fold into one `<service> N/N`
        // verdict; proof boots leave it off so `verify-uart` still sees every raw marker.
        nexus_abi::set_verdict_fold(nexus_abi::boot_should_fold_verdicts());
        // RFC-0068: arm EVERY service entering here so its scattered `debug_println` runtime traces
        // also fold — pre-`ready` markers tally into the `<service> N/N` verdict, post-`ready` traces
        // fold into recall-only detail (`NEXUS_LOG_EXPAND=<svc>`). Every service that reaches this
        // entry flushes a verdict, so no folded line is lost; failures and proof boots always print.
        nexus_abi::service_verdict_arm();
        // Configurable per-group expand: if this service is named in `NEXUS_LOG_EXPAND` (a comma list),
        // opt it out of folding so its full raw marker stream shows while every other group stays
        // compactly folded — `NEXUS_LOG_EXPAND=netstackd just start` to focus one service.
        if service_expand_requested() {
            nexus_abi::set_verdict_expand(true);
        }
        // ADR-0062: the boot stage this service belongs to must have opened before it runs.
        // This is the ONLY synchronization a service does at startup — no resume order, no
        // yields, no time caps decide when it starts.
        wait_for_stage();
        match entry() {
            Ok(()) => exit(0),
            Err(err) => {
                log_service_error::<E>(&err);
                exit(-1)
            }
        }
    }

    #[inline(always)]
    pub(crate) fn service_name() -> &'static str {
        let ptr = SERVICE_NAME_PTR.load(Ordering::Relaxed);
        let len = SERVICE_NAME_LEN.load(Ordering::Relaxed);
        if ptr == 0 || len == 0 {
            return "unknown";
        }
        let bytes = unsafe { slice::from_raw_parts(ptr as *const u8, len) };
        unsafe { core::str::from_utf8_unchecked(bytes) }
    }

    /// True when this service is listed in the `NEXUS_LOG_EXPAND` build env (a comma-separated set of
    /// group names) — then it prints raw (un-folded) so its full detail shows while others stay
    /// folded. Compile-time today (`just start` rebuilds); a runtime fw_cfg source can replace this.
    fn service_expand_requested() -> bool {
        match option_env!("NEXUS_LOG_EXPAND") {
            Some(list) => {
                let name = service_name();
                list.split(',').any(|g| g.trim() == name)
            }
            None => false,
        }
    }

    #[inline(always)]
    /// Records the service name for allocator/panic diagnostics.
    pub fn set_service_name(name: &'static str) {
        SERVICE_NAME_PTR.store(name.as_ptr() as usize, Ordering::Relaxed);
        SERVICE_NAME_LEN.store(name.len(), Ordering::Relaxed);
    }

    fn log_service_error<E>(_err: &E) {
        debug_write_bytes(b"service error svc=");
        debug_write_str(service_name());
        debug_write_bytes(b" type=");
        debug_write_str(type_name::<E>());
        debug_write_byte(b'\n');
    }

    mod alloc_log;
    use alloc_log::*;
}
