// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `SYSCALL_MM_STATS` (61, RFC-0098 C4, TASK-0286 P5) — the memory record
//! (`crate::accounting::MmStats`): the frame pool, the page tables, the objects, and
//! the caller's own residency, its charge and its limit (v8, ADR-0118). No authority: nothing
//! in it names another task.
//! OWNERS: @kernel-mm-team
//! STATUS: Functional
//! API_STABILITY: Unstable (versioned record)
//! TEST_COVERAGE: `accounting` host tests (layout, the short-buffer reject);
//!   `metricsd: mm snapshot ok (…)` reads it on every QEMU boot

use super::*;
use crate::accounting::{check_out_len, MM_STATS_BYTES};

/// Args: (out_ptr, out_len). Returns the bytes written.
pub(super) fn sys_mm_stats(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let (out_ptr, out_len) = (args.get(0), args.get(1));
    check_out_len(out_len).map_err(|_| AddressSpaceError::InvalidArgs)?;
    ensure_user_range(ctx, out_ptr, MM_STATS_BYTES, UserAccess::Write)?;
    let own = ctx.tasks.current_task().address_space();
    let (mut stats, _) = crate::mm::usage::snapshot(ctx.address_spaces, own);
    // TASK-0333 6a: the kernel objects that die with their last capability, counted so a
    // loop of exits proves they do (`SELFTEST: rss loop ok (… kobjects=0)`).
    stats.endpoints = ctx.router.live_endpoint_count() as u64;
    stats.timers = ctx.hart_timers.len() as u64;
    stats.waitsets = ctx.waitsets.len() as u64;
    stats.fences = ctx.fences.len() as u64;
    // RFC-0100 §4: what a purge may take from this caller now, and what purges took since boot.
    let pid = ctx.tasks.current_pid();
    // The caller's object names are copied out of its table first: the walk below is one
    // short hold of the object table per name, under no process lock (TASK-0330 P10).
    let mut own_objects = alloc::vec::Vec::new();
    if let Some(caps) = ctx.tasks.caps_of(pid) {
        caps.vmo_ids(&mut own_objects);
    }
    stats.own_purgeable_bytes = crate::mm::vmo::purge::unlocked_bytes(&own_objects);
    stats.purged_pages = crate::mm::vmo::purge::purged_pages();
    // RFC-0100 §5 (ADR-0087): what the stores hold now, and what came back since boot.
    let (squeezed, store_bytes, store_frames) = crate::mm::vmo::squeeze::stats();
    stats.squeezed_pages = squeezed;
    stats.store_bytes = store_bytes;
    stats.store_frames = store_frames;
    stats.inflated_pages = crate::mm::vmo::squeeze::inflated();
    // RFC-0100 §5 (ADR-0088): what the pager holds now, what came back, who waited for it.
    stats.swapped_pages = crate::mm::vmo::swap::swapped();
    stats.page_ins = crate::mm::vmo::swap::page_ins();
    stats.parked_faults = crate::mm::swap::parked();
    stats.swap_key = u64::from(crate::mm::swap::has_key());
    // TASK-0330 P10: what a storm of exits must bring back to where it began.
    stats.spaces = ctx.address_spaces.stats().live as u64;
    stats.tasks = crate::sched::record::held() as u64;
    // ADR-0118: what the caller's process pays for and how far it may go — its own account,
    // read in one hold of its lock (a limited spawner's child reads the account they share).
    (stats.own_charged_bytes, stats.own_limit_bytes) =
        ctx.tasks.current_process_task().process().charge_figures();
    let mut record = [0u8; MM_STATS_BYTES];
    let written = stats.encode(&mut record).map_err(|_| AddressSpaceError::InvalidArgs)?;
    // Through the caller's page table: a sibling thread may unmap the page since the check.
    super::user_copy::write_user(ctx, out_ptr, &record[..written])?;
    Ok(written)
}
