// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: collects `accounting::MmStats` from the owners of the truth
//! (RFC-0098 C4, TASK-0286 P5): the frame pool, the page-table allocator, the
//! VMO table and the region table of every address space. Nothing here counts
//! on its own — every number is read where it already lives.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the record and its checks are host-tested in
//!   `crate::accounting`; this read is proven by `KSELFTEST: mm frames (…)` and
//!   `metricsd: mm snapshot ok (…)` on every QEMU boot
//! INVARIANTS: resident bytes are VMO and kernel-placed regions (a device window
//!   is not memory); a shared VMO counts in every space that maps it (RSS). A space is held
//!   to copy a few regions out ([`each_region`]), never across the count of an object's
//!   pages (RFC-0102) — a read is a statistic of a space that changes beside it.

use super::address_space::{AddressSpaceManager, AsHandle};
use crate::accounting::MmStats;
use crate::sync::lock_rank::Class;
use crate::sync::ranked::RankedLock;
use crate::types::Pid;
use crate::va_space::{RegionKind, VaRegion};

/// What a usage read keeps of a region: copied out of the space's hold, read with it free.
#[derive(Clone, Copy)]
pub struct Seen {
    kind: RegionKind,
    lazy: bool,
    /// The object it maps (`0`: none).
    pub vmo: u32,
    offset: usize,
    len: usize,
}

impl Seen {
    fn of(region: &VaRegion) -> Self {
        let &VaRegion { kind, lazy, vmo, offset, len, .. } = region;
        Self { kind, lazy, vmo, offset, len }
    }

    /// Its resident bytes: what a lazy object's range touched (ADR-0077), else its length.
    fn resident(&self) -> usize {
        if self.lazy {
            super::vmo::committed_in(self.vmo, self.offset, self.len)
        } else {
            self.len
        }
    }
}

/// Regions copied out of one hold of a space.
const HOLD_REGIONS: usize = 16;

/// Every region of the space under `handle`, each handed to `f` with the space free. The
/// read resumes behind the last region it copied (`VaSpace::regions_from`), so a region that
/// stays is read once whatever is mapped or unmapped beside it. `owner` ends the read when
/// the space is that task's no more — a handle is a slot, and a slot is used again.
pub fn each_region(
    spaces: &AddressSpaceManager,
    handle: AsHandle,
    owner: Option<Pid>,
    mut f: impl FnMut(&Seen),
) {
    let mut from = 0usize;
    loop {
        let mut batch = [None::<Seen>; HOLD_REGIONS];
        let more = {
            let Ok(space) = spaces.get(handle) else { return };
            if owner.is_some_and(|pid| !space.owned_by(pid)) {
                return;
            }
            let rest = space.va_space().regions_from(from);
            for (slot, region) in batch.iter_mut().zip(rest) {
                *slot = Some(Seen::of(region));
                from = region.va.saturating_add(region.len);
            }
            rest.len() > HOLD_REGIONS
        };
        batch.iter().flatten().for_each(&mut f);
        if !more {
            return;
        }
    }
}

/// Resident, contiguous-DMA and reserved bytes of one address space.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpaceUsage {
    /// Committed bytes: every page of an eager region, the touched pages of a lazy one.
    pub rss: u64,
    pub dma: u64,
    /// Bytes of lazy regions not yet touched (ADR-0077).
    pub reserved: u64,
}

/// What every address space together holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpacesSummary {
    pub spaces: u64,
    pub rss_sum: u64,
    pub rss_max: u64,
}

/// How many spaces map each object (TASK-0333 6e, ADR-0085): `(vmo id, mappers)`, read once
/// per snapshot from every region table — an object with two or more is shared.
pub struct Mappers(alloc::vec::Vec<(u32, u32)>);

impl Mappers {
    /// Count over every space.
    pub fn census(spaces: &AddressSpaceManager) -> Self {
        let mut counts: alloc::vec::Vec<(u32, u32)> = alloc::vec::Vec::new();
        spaces.each(|handle| {
            // One space mapping an object twice is still one mapper.
            let mut seen: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
            each_region(spaces, handle, None, |region| {
                if region.vmo == 0 || seen.contains(&region.vmo) {
                    return;
                }
                seen.push(region.vmo);
                match counts.iter_mut().find(|(id, _)| *id == region.vmo) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((region.vmo, 1)),
                }
            });
        });
        Mappers(counts)
    }

    /// Whether another space maps `vmo` too.
    pub fn is_shared(&self, vmo: u32) -> bool {
        self.0.iter().any(|(id, n)| *id == vmo && *n >= 2)
    }
}

/// The resident bytes of the space under `handle` over objects another space maps too.
pub fn shared_bytes(
    spaces: &AddressSpaceManager,
    handle: AsHandle,
    owner: Option<Pid>,
    mappers: &Mappers,
) -> u64 {
    let mut shared = 0u64;
    each_region(spaces, handle, owner, |region| {
        if region.kind != RegionKind::Mmio && region.vmo != 0 && mappers.is_shared(region.vmo) {
            shared += region.resident() as u64;
        }
    });
    shared
}

/// The resident bytes of the space under `handle`, from its region table.
pub fn space_usage(
    spaces: &AddressSpaceManager,
    handle: AsHandle,
    owner: Option<Pid>,
) -> SpaceUsage {
    let mut usage = SpaceUsage::default();
    each_region(spaces, handle, owner, |region| match region.kind {
        RegionKind::Mmio => {}
        // A region over a lazy object costs what it touched (ADR-0077).
        _ if region.lazy => {
            let committed = region.resident();
            usage.rss += committed as u64;
            usage.reserved += region.len.saturating_sub(committed) as u64;
        }
        // (A thread's stack is lazy: the arm above.)
        RegionKind::Fixed | RegionKind::Stack => usage.rss += region.len as u64,
        RegionKind::Vmo => {
            usage.rss += region.len as u64;
            if super::vmo::is_contiguous(region.vmo) {
                usage.dma += region.len as u64;
            }
        }
    });
    usage
}

/// Each followed process's committed high-water (`crate::growth`).
static MARKS: RankedLock<crate::growth::Marks> =
    RankedLock::new(Class::Leaf, crate::growth::Marks::new());

/// At a reap (TASK-0333 6b-3): every live space measured against the high-water last reported
/// for its process; one that reached a new high by a step is named — `KINIT: mm grew (pid= sid=
/// rss= by=)`. The first sight of a process sets its mark silently. A process is its address
/// space (ADR-0082): a thread's is its leader's, measured once, there.
pub fn report_growth(tasks: &crate::task::TaskTable, spaces: &AddressSpaceManager) {
    for (pid, task) in tasks.all() {
        let index = pid.as_raw();
        let Some(handle) = task.address_space().filter(|_| task.leader().is_none()) else {
            continue;
        };
        let (rss, sid) = (space_usage(spaces, handle, Some(pid)).rss, task.service_id());
        let grew = MARKS.lock().note(index, sid, rss);
        if let Some(by) = grew {
            log_info!(target: "mm", "KINIT: mm grew (pid={} sid={:#x} rss={} by={})", index, sid, rss, by);
        }
    }
}

/// The record for a caller whose space is `own` (none: the kernel's view), and
/// the summary over every space.
pub fn snapshot(spaces: &AddressSpaceManager, own: Option<AsHandle>) -> (MmStats, SpacesSummary) {
    // ADR-0118: nobody's charge and no limit — the kernel's view; `mm_stats` writes the
    // calling process's own figures over them.
    let mut stats = MmStats { own_limit_bytes: crate::mm::charge::NO_LIMIT, ..MmStats::default() };
    if let Some(pool) = super::frame_pool::stats() {
        stats.banks = pool.banks as u64;
        stats.total = pool.total as u64;
        stats.free = pool.free as u64;
        stats.reserved = pool.reserved as u64;
        stats.excluded = pool.excluded as u64;
        stats.allocs = pool.allocs;
        stats.frees = pool.frees;
        stats.exhausted = pool.exhausted;
    }
    stats.pt_frames = super::page_table::PageTable::allocation_stats().live as u64;
    let (vmos, vmo_bytes, dma_bytes, committed) = super::vmo::stats();
    (stats.vmos, stats.vmo_bytes, stats.dma_bytes, stats.vmo_committed) =
        (vmos as u64, vmo_bytes as u64, dma_bytes as u64, committed as u64);
    if let Some(own) = own {
        let mappers = Mappers::census(spaces);
        let usage = space_usage(spaces, own, None);
        (stats.own_rss_bytes, stats.own_dma_bytes, stats.own_reserved_bytes) =
            (usage.rss, usage.dma, usage.reserved);
        stats.own_shared_bytes = shared_bytes(spaces, own, None, &mappers);
    }
    // ADR-0085: the level and its watermarks, from the one tracker over the pool.
    if let Some((level, marks)) = super::pressure_endpoint::state() {
        stats.pressure_level = level as u64;
        (stats.watermark_warn, stats.watermark_critical, stats.watermark_emergency) =
            (marks.warn, marks.critical, marks.emergency);
    }
    let mut summary = SpacesSummary::default();
    spaces.each(|handle| {
        let rss = space_usage(spaces, handle, None).rss;
        summary.spaces += 1;
        summary.rss_sum += rss;
        summary.rss_max = summary.rss_max.max(rss);
    });
    (stats, summary)
}
