// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Boot-time proof of the memory pressure sink (TASK-0333 6e-0, ADR-0085, RFC-0100 §3)
//! against the real syscall table: a task binds its endpoint (`SYSCALL_MEM_PRESSURE_BIND`) and
//! the level of the moment arrives as one `OP_MEMORY_PRESSURE` frame with the pool's free and
//! total frames; an injected `warn` arrives as the next frame; a second process's bind is
//! refused with `EPERM` while the first holds the sink; the holder's clear frees it. A real
//! level change needs a pool run low — the `lowmem` lane of 6f; the delivery path it would take
//! is the one proven here. The purge (RFC-0100 §4, 6e-3) rides the same delivery: a lazy object
//! its owner unlocked loses its pages when `warn` is delivered and says so at the lock; a locked
//! object, a device-bound one, an eager one and a mapped one are never touched. The backing
//! stages' codec (RFC-0100 §5, 6f-0) is measured here where it will run: a sample of the
//! image's pages round-trips through the page compressor, the ratio and the cost per page on
//! this hart are the numbers 6f-1 and 6f-2 are cut by.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `KSELFTEST: mem pressure notify ok (…)`, `KSELFTEST: vmo purge ok (…)`,
//!   `KSELFTEST: mem compress ok (…)`, every QEMU lane and the board ladder

use super::Context;
use crate::cap::{CapError, Rights};
use crate::mm::pressure_endpoint;
use crate::pressure::{self, Level};
use crate::syscall::{api, Args, Error as SysError, SyscallTable, SYSCALL_MEM_PRESSURE_BIND};
use crate::task::Pid;

// TASK-0333 6f-1 (ADR-0087): the squeeze — the next backing stage, in its own file beside this
// one (the selftest root sits at its module-size ratchet).
#[path = "squeeze.rs"]
mod squeeze;
pub(super) use squeeze::run_squeeze_selftest;
// TASK-0333 6f-2 (ADR-0088): the swap stage — the records sealed out to the pager and back.
#[path = "swap.rs"]
mod swap;
pub(super) use swap::run_swap_selftest;
// TASK-0352 P5–P7 (ADR-0093): the tables grow — heap arenas, the sparse page map, the region,
// capability and endpoint tables past their old constants.
#[path = "tables.rs"]
mod tables;
pub(super) use tables::run_tables_selftests;

/// Bootstrap cap slot above the process-ctl selftest's (55).
const SINK_SLOT: usize = 56;

fn bind(table: &SyscallTable, ctx: &mut api::Context<'_>, slot: usize) -> Result<usize, SysError> {
    table.dispatch(SYSCALL_MEM_PRESSURE_BIND, ctx, &Args::new([slot, 0, 0, 0, 0, 0]))
}

/// The one frame waiting on `ep`, decoded.
fn heard(router: &crate::ipc::Router, ep: u32) -> Option<(Level, u64, u64)> {
    router.recv(ep).ok().and_then(|msg| pressure::decode(msg.payload.as_slice()))
}

pub(super) fn run_pressure_selftests(ctx: &mut Context<'_>) {
    ctx.tasks.set_current(Pid::KERNEL);
    let holder = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let stranger = ctx.tasks.selftest_create_dummy_task(Pid::KERNEL, ctx.scheduler);
    let mut sinks = [0u32; 2];
    for (pid, sink) in [holder, stranger].into_iter().zip(sinks.iter_mut()) {
        let Ok(ep) = ctx.router.create_endpoint(4, Some(pid.as_raw())) else {
            log_error!(target: "selftest", "KSELFTEST: mem pressure notify FAIL (create)");
            return;
        };
        let cap = ctx.router.mint(ep, Rights::RECV | Rights::SEND).ok();
        let set = cap.and_then(|cap| ctx.tasks.caps_of_mut(pid)?.set(SINK_SLOT, cap).ok());
        if set.is_none() {
            log_error!(target: "selftest", "KSELFTEST: mem pressure notify FAIL (caps)");
            return;
        }
        *sink = ep;
    }
    let mut table = SyscallTable::new();
    api::install_handlers(&mut table);
    let timer = ctx.hal.timer();
    let mut sys = api::Context::new(
        ctx.scheduler,
        ctx.tasks,
        ctx.router,
        ctx.address_spaces,
        timer,
        ctx.hart_timers,
        ctx.waitsets,
        ctx.fences,
    );
    // The holder binds: the level of the moment is the first frame, with the pool's counts.
    sys.tasks.set_current(holder);
    let bound = bind(&table, &mut sys, SINK_SLOT);
    pressure_endpoint::selftest_dispatch(sys.router);
    let first = heard(sys.router, sinks[0]);
    // A change: `warn` left pending as the pool would, delivered on the next dispatch.
    pressure_endpoint::selftest_inject(Level::Warn);
    pressure_endpoint::selftest_dispatch(sys.router);
    let second = heard(sys.router, sinks[0]);
    // A stranger is refused while the holder holds the sink; its endpoint hears nothing.
    sys.tasks.set_current(stranger);
    let refused = bind(&table, &mut sys, SINK_SLOT);
    pressure_endpoint::selftest_dispatch(sys.router);
    let stranger_heard = heard(sys.router, sinks[1]);
    // The holder clears; the sink is free for the service of record (memd).
    sys.tasks.set_current(holder);
    let cleared = bind(&table, &mut sys, usize::MAX);
    let free_again = pressure_endpoint::binding().is_none() && !pressure_endpoint::pending();
    sys.tasks.set_current(Pid::KERNEL);
    let denied = SysError::Capability(CapError::PermissionDenied);
    match (bound, first, second, refused, stranger_heard, cleared, free_again) {
        (
            Ok(0),
            Some((level, free, total)),
            Some((Level::Warn, _, _)),
            Err(e),
            None,
            Ok(0),
            true,
        ) if e == denied && total > 0 && free <= total => {
            log_info!(
                target: "selftest",
                "KSELFTEST: mem pressure notify ok (level={} then=warn reject=denied free={} total={})",
                level.name(),
                free,
                total
            );
        }
        (bound, first, second, refused, stranger_heard, cleared, free_again) => log_error!(
            target: "selftest",
            "KSELFTEST: mem pressure notify FAIL (bind={:?} first={:?} second={:?} refused={:?} stranger={:?} cleared={:?} free={})",
            bound,
            first,
            second,
            refused,
            stranger_heard,
            cleared,
            free_again
        ),
    }
}

/// RFC-0100 §4: a lazy object its owner unlocked loses its pages when `warn` is delivered —
/// through the same dispatch the sink is served by — and says so at the lock; the unlock is
/// refused for a device-bound, an eager and a mapped object; a locked object keeps its pages.
pub(super) fn run_purge_selftest(ctx: &mut Context<'_>) {
    use crate::mm::vmo::{self, purge, VmoKind};
    use crate::mm::PAGE_SIZE;
    use crate::vmo_lifetime::PurgeRefusal;
    const PAGES: usize = 4;
    let reach = crate::dma_reach::DmaReach::ALL;
    // Held by this test, as a service holds its cache, until the objects go at the end.
    let (Ok((cache, f0)), Ok((bound, f1)), Ok((eager, f2))) = (
        vmo::create(PAGES * PAGE_SIZE, VmoKind::Lazy, &reach, None),
        vmo::create(PAGE_SIZE, VmoKind::Lazy, &reach, None),
        vmo::create(PAGE_SIZE, VmoKind::Anon, &reach, None),
    ) else {
        log_error!(target: "selftest", "KSELFTEST: vmo purge FAIL (create)");
        return;
    };
    let committed =
        (0..PAGES).all(|i| vmo::commit(cache, i).is_ok()) && vmo::commit(bound, 0).is_ok();
    // A device was told the bound object's runs (a GPU binding is the same fact). The device
    // has a steward, so the object is freed at its end, before the record is retired.
    let device = super::vmo_runs::claimed_record(5);
    let _ = vmo::name_for_device(bound, device);
    let reject_bound = purge::unlock(bound);
    let reject_eager = purge::unlock(eager);
    // Mapped by a space (the object's own count): no unlock until the space is gone.
    let rw = crate::mm::PageFlags::VALID | crate::mm::PageFlags::USER | crate::mm::PageFlags::READ;
    let mapper = ctx.address_spaces.create().ok().filter(|&handle| {
        ctx.address_spaces.get(handle).is_ok_and(|mut space| {
            let (va, len) = (PAGE_SIZE, PAGES * PAGE_SIZE);
            crate::mm::space_regions::record_lazy(&mut space, va, len, rw.bits(), cache).is_ok()
        })
    });
    let reject_mapped = match mapper {
        Some(handle) => {
            let refused = purge::unlock(cache);
            let _ = ctx.address_spaces.destroy(handle);
            refused
        }
        None => Ok(()),
    };
    // Locked, a purge takes nothing from it.
    let kept = purge::purge_unlocked() == 0
        && vmo::committed_in(cache, 0, PAGES * PAGE_SIZE) == PAGES * PAGE_SIZE;
    let unlocked = purge::unlock(cache);
    let before = purge::purged_pages();
    // The level change delivers the purge (ADR-0085's path), not a call of this test's.
    pressure_endpoint::selftest_inject(Level::Warn);
    pressure_endpoint::selftest_dispatch(ctx.router);
    let dropped = purge::purged_pages().saturating_sub(before);
    let empty = vmo::committed_in(cache, 0, PAGES * PAGE_SIZE) == 0;
    let relocked = purge::lock(cache);
    let bound_kept = vmo::committed_in(bound, 0, PAGE_SIZE) == PAGE_SIZE;
    drop((f0, f1, f2));
    for id in [cache, bound, eager] {
        let _ = vmo::destroy(id);
    }
    let _ = crate::mm::devices::retire(device);
    let refused = |refusal| Err(purge::PurgeError::Refused(refusal));
    if committed
        && reject_bound == refused(PurgeRefusal::DeviceBound)
        && reject_eager == refused(PurgeRefusal::Kind)
        && reject_mapped == refused(PurgeRefusal::Mapped)
        && kept
        && unlocked == Ok(())
        && dropped == PAGES as u64
        && empty
        && relocked == Ok(true)
        && bound_kept
    {
        log_info!(
            target: "selftest",
            "KSELFTEST: vmo purge ok (pages={} purged={} relocked=purged reject=bound,eager,mapped)",
            PAGES,
            dropped
        );
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: vmo purge FAIL (committed={} bound={:?} eager={:?} mapped={:?} kept={} unlocked={:?} dropped={} empty={} relocked={:?} bound_kept={})",
            committed,
            reject_bound,
            reject_eager,
            reject_mapped,
            kept,
            unlocked,
            dropped,
            empty,
            relocked,
            bound_kept
        );
    }
}

/// RFC-0100 §5 (TASK-0333 6f-0): the page compressor measured on the hart it will run on. The
/// sample is the kernel image's pages at one stride — text, rodata, data, the stack — each
/// copied once (the live stack changes under the test), compressed, decompressed and compared.
/// Zeroed pages are counted and skipped: a pool keeps a zero page as a fact, not a blob, and
/// they would flatter the ratio. The marker carries the ratio of the pages with content, how
/// many came out smaller than a page (the ones a pool would keep) and the cost per page both
/// ways.
pub(super) fn run_compress_selftest(ctx: &mut Context<'_>) {
    use crate::hal::Timer;
    use crate::mm::PAGE_SIZE;
    // 256 candidates across the whole image (≈ 30 with content: the text, rodata, data — the
    // rest is zeroed bss, heap and stack); 32 pages bound the boot's cost on a slow emulator.
    const PAGES: usize = 32;
    const CANDIDATES: usize = 256;
    let (start, end) = crate::boot_image::range();
    let span = end.saturating_sub(start) / PAGE_SIZE;
    if span < CANDIDATES {
        log_error!(target: "selftest", "KSELFTEST: mem compress FAIL (image pages={})", span);
        return;
    }
    let stride = span / CANDIDATES;
    let mut table = alloc::boxed::Box::new(nexus_compress::Table::new());
    let mut page = alloc::vec![0u8; PAGE_SIZE];
    let mut blob = alloc::vec![0u8; nexus_compress::max_compressed_len(PAGE_SIZE)];
    let mut back = alloc::vec![0u8; PAGE_SIZE];
    let timer = ctx.hal.timer();
    let (mut pages, mut zero, mut bytes, mut smaller, mut mismatched) = (0usize, 0, 0usize, 0, 0);
    let (mut compress_ns, mut inflate_ns) = (0u64, 0u64);
    for i in 0..CANDIDATES {
        if pages == PAGES {
            break;
        }
        let at = start + i * stride * PAGE_SIZE;
        // SAFETY: `[at, at + PAGE_SIZE)` lies inside the image range the linker defined
        // (`i * stride < span`), mapped readable for the kernel's lifetime; the bytes are
        // copied once and only the copy is used.
        let src = unsafe { core::slice::from_raw_parts(at as *const u8, PAGE_SIZE) };
        page.copy_from_slice(src);
        if page.iter().all(|&b| b == 0) {
            zero += 1;
            continue;
        }
        pages += 1;
        let t0 = timer.now();
        let n = match nexus_compress::compress(&page, &mut blob, &mut table) {
            Ok(n) => n,
            Err(e) => {
                log_error!(target: "selftest", "KSELFTEST: mem compress FAIL (page={} {:?})", i, e);
                return;
            }
        };
        let t1 = timer.now();
        let m = nexus_compress::decompress(&blob[..n], &mut back);
        let t2 = timer.now();
        compress_ns += t1.saturating_sub(t0);
        inflate_ns += t2.saturating_sub(t1);
        bytes += n;
        smaller += usize::from(n < PAGE_SIZE);
        mismatched += usize::from(m != Ok(PAGE_SIZE) || back != page);
    }
    let per_page_us = |ns: u64| (ns / pages.max(1) as u64 + 500) / 1000;
    if mismatched == 0 && pages > 0 {
        log_info!(
            target: "selftest",
            "KSELFTEST: mem compress ok (pages={} zero={} ratio={}% smaller={} us_per_page={} inflate_us_per_page={} sample=image)",
            pages,
            zero,
            bytes * 100 / (pages * PAGE_SIZE),
            smaller,
            per_page_us(compress_ns),
            per_page_us(inflate_ns)
        );
    } else {
        log_error!(
            target: "selftest",
            "KSELFTEST: mem compress FAIL (pages={} zero={} mismatched={})",
            pages,
            zero,
            mismatched
        );
    }
}
