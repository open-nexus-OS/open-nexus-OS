// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the broker's trusted job kinds (RFC-0122 §5) — the system's own input, computed
//! on the broker's pool: the proof transform, an SVG rasterized in row bands, the
//! interaction-net tree sum. Each computes in place on the job's object and answers a
//! header; the broker writes it and sends the event. Bounded everything: an oversized job is
//! refused by its header; a pool failure falls back to the inline path (the same bytes,
//! `workers = 0` said honestly).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers `SELFTEST: pinched determinism ok` / `pinched bounded ok` /
//!   `pinched svg ok`; the transforms are host-tested in broker.rs
//! ADR: docs/adr/0045-pinched-compute-broker-and-backends.md

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use nexus_sync::SpinLock;

use super::emit_line;
use crate::broker::mix_u32;
use crate::os_lite_inet::handle_inet_tree_sum;
use crate::protocol::*;
use crate::{MAX_JOB_ELEMS, MAX_SVG_BYTES, MAX_SVG_JOB_DIM};

/// Static job buffer: the workpool workers and the server loop share it via
/// atomics (disjoint chunks per worker — no locks, no per-request allocation;
/// its size is fixed at build time).
static JOB_BUF: [AtomicU32; MAX_JOB_ELEMS] = [const { AtomicU32::new(0) }; MAX_JOB_ELEMS];

/// Whether the workpool came up; false = inline fallback (workers = 0).
pub(crate) static POOL_READY: AtomicBool = AtomicBool::new(false);

/// The in-flight SVG job the workers rasterize from. The server publishes the
/// Arc BEFORE signalling the job fence and clears it after the done fence;
/// workers take the lock only long enough to clone the Arc (read-only share,
/// no lock held across the raster loop).
static SVG_JOB: SpinLock<Option<Arc<SvgJob>>> = SpinLock::new(None);

struct SvgJob {
    plan: nexus_svg::RasterPlan,
    w: usize,
}

/// Worker progress steps for the SVG job (diagnosis: where does it die?).
/// 1 = entered, 2 = plan cloned, 3 = scratch built, 4 = first row done,
/// 5 = all rows done.
static SVG_STEP: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

/// The `JOB_MAP_MIX_U32` job on the shared buffer (workpool JobFn shape).
extern "C" fn job_map_mix(start: usize, end: usize, _ctx: *mut u8) {
    for slot in JOB_BUF.iter().take(end).skip(start) {
        slot.store(mix_u32(slot.load(Ordering::Relaxed)), Ordering::Relaxed);
    }
}

/// The `JOB_SVG_RASTER` job: rows `[start, end)` of the published plan.
/// Each row rasterizes into a stack buffer and lands as u32le pixels in the
/// shared atomic buffer (disjoint per-row ranges — no worker overlap). The
/// per-worker scratch is ONE bounded allocation per job (batch path; the
/// row loop is hot, so nothing here allocates per row).
extern "C" fn job_svg_rows(start: usize, end: usize, _ctx: *mut u8) {
    let step = &SVG_STEP[start % 4];
    step.store(1, Ordering::Release);
    let job = SVG_JOB.lock().clone();
    let Some(job) = job else {
        return;
    };
    step.store(2, Ordering::Release);
    let mut scratch = job.plan.scratch();
    step.store(3, Ordering::Release);
    let mut row = [0u8; MAX_SVG_JOB_DIM * 4];
    for y in start..end {
        let buf = &mut row[..job.w * 4];
        buf.fill(0);
        if job.plan.rasterize_rows(y as u32, y as u32 + 1, &mut scratch, buf).is_err() {
            // Bounded silent: the parent's digest check reports the mismatch.
            return;
        }
        let base = y * job.w;
        for (x, px) in buf.chunks_exact(4).enumerate() {
            let value = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
            JOB_BUF[base + x].store(value, Ordering::Relaxed);
        }
        step.store(4, Ordering::Release);
    }
    step.store(5, Ordering::Release);
}

/// Runs one trusted job to its end and answers its header (`a` = elements written, `b` = the
/// pool's width that ran it, 0 for the inline path).
pub(crate) fn run(kind: u8, params: &[u8], vmo: u32, io_buf: &mut Vec<u8>) -> Header {
    let word = |params: &[u8]| match params {
        &[a, b, c, d] => Some(u32::from_le_bytes([a, b, c, d]) as usize),
        _ => None,
    };
    match (kind, word(params)) {
        (JOB_MAP_MIX_U32, Some(total)) => mix(total, vmo, io_buf),
        (JOB_SVG_RASTER, _) => svg(params, vmo, io_buf),
        (JOB_INET_TREE_SUM, Some(depth)) => handle_inet_tree_sum(vmo, depth),
        (JOB_MAP_MIX_U32 | JOB_INET_TREE_SUM, None) => finish(vmo, STATUS_MALFORMED, 0, 0),
        _ => finish(vmo, STATUS_BAD_KIND, 0, 0),
    }
}

/// `JOB_MAP_MIX_U32`: stage in, compute, stage out.
fn mix(total: usize, vmo: u32, io_buf: &mut Vec<u8>) -> Header {
    if total == 0 || total > MAX_JOB_ELEMS {
        emit_line("pinched: job reject (oversize total)");
        return finish(vmo, STATUS_OVERSIZED, 0, 0);
    }
    let need = DATA_OFFSET + total * 4;
    if vmo_capacity(vmo).map_or(true, |len| len < need) {
        emit_line("pinched: job reject (vmo capacity)");
        return finish(vmo, STATUS_OVERSIZED, 0, 0);
    }

    // Stage in: VMO payload → shared atomic buffer.
    io_buf.clear();
    io_buf.resize(total * 4, 0);
    if nexus_abi::vmo_read(vmo, DATA_OFFSET, io_buf.as_mut_slice()).is_err() {
        return finish(vmo, STATUS_IO, 0, 0);
    }
    for (i, chunk) in io_buf.chunks_exact(4).enumerate() {
        let value = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        JOB_BUF[i].store(value, Ordering::Relaxed);
    }

    // Compute: workpool run Ok PROVES all workers finished their chunks
    // (the done fence requires done_count == workers); on any failure the
    // inline path produces the identical result with workers = 0.
    let workers: u32 = if POOL_READY.load(Ordering::Acquire)
        && nexus_workpool::run(total, job_map_mix, core::ptr::null_mut(), 5_000_000_000).is_ok()
    {
        nexus_workpool::workers() as u32
    } else {
        job_map_mix(0, total, core::ptr::null_mut());
        0
    };

    // Stage out: payload FIRST, header LAST (release fence for the poller).
    for (i, chunk) in io_buf.chunks_exact_mut(4).enumerate() {
        chunk.copy_from_slice(&JOB_BUF[i].load(Ordering::Relaxed).to_le_bytes());
    }
    if nexus_abi::vmo_write(vmo, DATA_OFFSET, io_buf.as_slice()).is_err() {
        return finish(vmo, STATUS_IO, 0, 0);
    }
    finish(vmo, STATUS_OK, total as u32, workers)
}

/// `JOB_SVG_RASTER`: parse + plan once, publish the plan, rasterize
/// row bands on the workpool, stage the pixels out. Same bounded/fail-open
/// contract as the mix job (inline fallback reports `workers = 0`).
fn svg(params: &[u8], vmo: u32, io_buf: &mut Vec<u8>) -> Header {
    let &[w0, w1, h0, h1, l0, l1, l2, l3] = params else {
        return finish(vmo, STATUS_MALFORMED, 0, 0);
    };
    let w = u16::from_le_bytes([w0, w1]) as usize;
    let h = u16::from_le_bytes([h0, h1]) as usize;
    let svg_len = u32::from_le_bytes([l0, l1, l2, l3]) as usize;
    if w == 0 || h == 0 || w > MAX_SVG_JOB_DIM || h > MAX_SVG_JOB_DIM || w * h > MAX_JOB_ELEMS {
        emit_line("pinched: svg reject (dimensions)");
        return finish(vmo, STATUS_OVERSIZED, 0, 0);
    }
    if svg_len == 0 || svg_len > MAX_SVG_BYTES {
        emit_line("pinched: svg reject (source size)");
        return finish(vmo, STATUS_OVERSIZED, 0, 0);
    }
    let need = DATA_OFFSET + svg_len.max(w * h * 4);
    if vmo_capacity(vmo).map_or(true, |len| len < need) {
        emit_line("pinched: svg reject (vmo capacity)");
        return finish(vmo, STATUS_OVERSIZED, 0, 0);
    }

    // Stage in: SVG source bytes.
    io_buf.clear();
    io_buf.resize(svg_len, 0);
    if nexus_abi::vmo_read(vmo, DATA_OFFSET, io_buf.as_mut_slice()).is_err() {
        return finish(vmo, STATUS_IO, 0, 0);
    }
    // Parse + plan ONCE; workers share the immutable plan via Arc. These are
    // bounded per-job allocations (batch path), not per-row.
    let Ok(src) = core::str::from_utf8(io_buf.as_slice()) else {
        return finish(vmo, STATUS_BAD_INPUT, 0, 0);
    };
    let plan = match nexus_svg::parse_svg(src)
        .and_then(|doc| nexus_svg::plan_document_at(&doc, w as u32, h as u32))
    {
        Ok(plan) => plan,
        Err(_) => {
            emit_line("pinched: svg reject (parse/plan)");
            return finish(vmo, STATUS_BAD_INPUT, 0, 0);
        }
    };
    *SVG_JOB.lock() = Some(Arc::new(SvgJob { plan, w }));

    // Compute over rows; run() Ok proves every worker finished its band.
    // Generous deadline: an SVG raster is a batch job and icount TCG
    // soft-float is slow; a timeout POISONS the pool (workers unknown), so
    // the deadline must dominate the worst honest run, not the average.
    let workers: u32 = if POOL_READY.load(Ordering::Acquire) {
        match nexus_workpool::run(h, job_svg_rows, core::ptr::null_mut(), 6_000_000_000) {
            Ok(()) => nexus_workpool::workers() as u32,
            Err(_) => {
                let (alive, woke, done) = nexus_workpool::pool::selftest_debug();
                emit_line(match (alive, woke > 0, done) {
                    (a, _, _) if a < nexus_workpool::workers() => {
                        "pinched: svg run FAIL (worker died)"
                    }
                    (_, false, _) => "pinched: svg run FAIL (workers never woke)",
                    (_, true, 0) => "pinched: svg run FAIL (woke, done=0)",
                    (_, true, 1) => "pinched: svg run FAIL (woke, done=1)",
                    _ => "pinched: svg run FAIL (woke, done=2?)",
                });
                // Which step did the first two bands reach? (their chunk starts)
                let second = nexus_workpool::chunk_bounds(h, nexus_workpool::workers(), 1).0;
                emit_line(
                    match (
                        SVG_STEP[0].load(Ordering::Acquire),
                        SVG_STEP[second % 4].load(Ordering::Acquire),
                    ) {
                        (0, b) if b > 0 => "pinched: svg step a=0 (band0 never entered)",
                        (a, 0) if a > 0 => "pinched: svg step b=0 (band1 never entered)",
                        (0, 0) => "pinched: svg step both=0",
                        (1, _) | (_, 1) => "pinched: svg step stuck=1 (plan clone)",
                        (2, _) | (_, 2) => "pinched: svg step stuck=2 (scratch alloc)",
                        (3, _) | (_, 3) => "pinched: svg step stuck=3 (first row)",
                        (4, _) | (_, 4) => "pinched: svg step stuck=4 (mid rows)",
                        _ => "pinched: svg step both=5 (completed?!)",
                    },
                );
                job_svg_rows(0, h, core::ptr::null_mut());
                0
            }
        }
    } else {
        job_svg_rows(0, h, core::ptr::null_mut());
        0
    };
    *SVG_JOB.lock() = None;
    emit_line(if workers > 0 {
        "pinched: svg raster done (par)"
    } else {
        "pinched: svg raster done (inline)"
    });

    // Stage out: pixels FIRST, header LAST.
    io_buf.clear();
    io_buf.resize(w * h * 4, 0);
    for (i, chunk) in io_buf.chunks_exact_mut(4).enumerate() {
        chunk.copy_from_slice(&JOB_BUF[i].load(Ordering::Relaxed).to_le_bytes());
    }
    if nexus_abi::vmo_write(vmo, DATA_OFFSET, io_buf.as_slice()).is_err() {
        return finish(vmo, STATUS_IO, 0, 0);
    }
    finish(vmo, STATUS_OK, (w * h) as u32, workers)
}

/// The header a trusted job answers.
pub(crate) fn finish(_vmo: u32, status: u32, elems: u32, workers: u32) -> Header {
    Header { status, a: elems, b: workers, c: 0, d: 0 }
}

/// VMO capacity via cap_query (kind_tag 1 = VMO; the vfsd splice pattern).
pub(crate) fn vmo_capacity(slot: u32) -> Option<usize> {
    let mut query = nexus_abi::CapQuery::default();
    if nexus_abi::cap_query(slot, &mut query).is_err() || query.kind_tag != 1 {
        return None;
    }
    Some(query.len as usize)
}
