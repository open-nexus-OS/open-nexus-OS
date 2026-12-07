// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a JPEG decode from request to rows (RFC-0123 §1, §2). The request — the size the
//! picture is brought to and the window of it — picks the scale each block is transformed at
//! (an eighth, a quarter, a half or all of it: the coarsest that still covers the size) and
//! the blocks that are kept at all. Then, a batch of MCU rows a step:
//!
//! - a picture coded in one pass over all components is decoded as it is read: entropy stage,
//!   transform, colour, scale, and the batch's coefficients are forgotten;
//! - a progressive picture, or one whose components come in scans of their own, has every scan
//!   read into the window's coefficients first and is then shown batch by batch.
//!
//! The entropy stage runs on the calling thread; the transform and the rows run in bands on
//! as many threads as the caller's [`Bands`] has. The result does not depend on them.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the JPEG conformance corpus (full size and reduced, one thread against
//!   many); tests/reject.rs; tests/fidelity.rs (windows, sizes)

use super::bits::skip_scan_data;
use super::coef::Store;
use super::render::{band, transform, Plane, Up, View};
use super::scan::{Blocks, Scan};
use super::{Color, Head, Next, ScanHead};
use crate::budget::Budget;
use crate::scale::ScalePlan;
use crate::{Bands, Error, Limits, Rect, Step};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// MCU rows of the picture a step decodes or shows.
const BATCH: usize = 16;
/// MCU rows of one scan a step reads while a picture's scans are collected.
const SCAN_ROWS: usize = 64;
/// Bands a batch is cut into at most.
const BANDS: usize = 16;
/// Below this many samples a batch is not worth a second thread.
const INLINE_BELOW: usize = 4096;
/// A picture with more scans than this is refused: each one is a pass over its blocks.
const MAX_SCANS: u32 = 128;

const INTERNAL: Error = Error::Malformed("jpeg: rows out of step");

/// A component at the scale of this decode.
struct Comp {
    /// Samples per block side: 8, 4, 2 or 1.
    n: usize,
    /// Block rows per MCU row of the picture.
    v: usize,
    /// Kept block columns and rows: the first, and the one past the last.
    cols: (usize, usize),
    rows: (usize, usize),
    quant: [u16; 64],
    latched: bool,
}

enum Phase {
    /// One scan holds the picture: decoded and shown batch by batch.
    Streaming,
    /// The scans are read into the kept coefficients.
    Scans,
    /// The kept coefficients are shown.
    Showing,
}

/// Which scans a picture has had: per component, per coefficient the bit position its last
/// scan left it at (-1: none yet).
struct Progression {
    at: [[i8; 64]; 3],
}

impl Progression {
    fn admit(&mut self, head: &Head<'_>, scan: &ScanHead) -> Result<(), Error> {
        const ORDER: Error = Error::Malformed("jpeg: scan out of order");
        let comps = &scan.comps[..scan.ncomp];
        if !head.progressive {
            for &(ci, ..) in comps {
                if self.at[ci][0] >= 0 {
                    return Err(ORDER);
                }
                self.at[ci] = [0; 64];
            }
            return Ok(());
        }
        let (ss, se, ah, al) = (scan.ss, scan.se, scan.ah, scan.al);
        let shaped = se < 64
            && ss <= se
            && al <= 13
            && (ah == 0 || ah == al + 1)
            && if ss == 0 { se == 0 } else { scan.ncomp == 1 };
        if !shaped {
            return Err(Error::Malformed("jpeg: scan parameters"));
        }
        for &(ci, ..) in comps {
            if ss > 0 && self.at[ci][0] < 0 {
                return Err(ORDER);
            }
            for at in &mut self.at[ci][ss..=se] {
                // A first scan of a coefficient that had one, or a refinement that does not
                // continue where the last scan stopped.
                if (ah == 0) != (*at < 0) || (ah != 0 && i64::from(*at) != i64::from(ah)) {
                    return Err(ORDER);
                }
                *at = al as i8;
            }
        }
        Ok(())
    }
}

/// A JPEG decode in progress.
pub(crate) struct Jpeg<'a> {
    head: Head<'a>,
    limits: Limits,
    comps: Vec<Comp>,
    blocks: Blocks,
    color: Color,
    plan: ScalePlan,
    stores: Vec<Store>,
    planes: Vec<Plane>,
    scan: Option<Scan<'a>>,
    phase: Phase,
    progression: Progression,
    scans: u32,
    /// The next MCU row of the picture to decode or show, and the one past the last needed.
    row: usize,
    row_end: usize,
    next_target: usize,
}

impl<'a> Jpeg<'a> {
    /// The picture brought to `scaled`, of which `window` is decoded.
    pub(crate) fn new(
        bytes: &'a [u8],
        scaled: (u32, u32),
        window: Rect,
        limits: &Limits,
        budget: &mut Budget,
    ) -> Result<Self, Error> {
        let (head, first) = Head::parse(bytes, limits)?;
        let (width, height) = (head.width, head.height);
        let frame = &head.comps[..head.ncomp];
        let hmax = frame.iter().map(|c| c.h).max().unwrap_or(1);
        let vmax = frame.iter().map(|c| c.v).max().unwrap_or(1);
        let scaled = (scaled.0 as usize, scaled.1 as usize);
        // The coarsest transform size whose picture still covers the size asked for.
        let native = |n: usize| ((width * n).div_ceil(8), (height * n).div_ceil(8));
        let n = [1, 2, 4].into_iter().find(|&n| native(n).0 >= scaled.0 && native(n).1 >= scaled.1);
        let n = n.unwrap_or(8);
        let plan = ScalePlan::new(native(n), scaled, window, true)?;
        let (x0, x1) = (plan.src_x0, plan.src_x0 + plan.src_cols);
        let (y0, y1) = plan.src_rows();
        // The rows of the picture one target row is made of, and what the filter reads beside.
        let carry = native(n).1.div_ceil(scaled.1) + 5;
        let streaming = !head.progressive && first.ncomp == head.ncomp;

        let mut comps = Vec::new();
        let mut stores = Vec::new();
        let mut planes = Vec::new();
        for list in
            [comps.try_reserve_exact(3), stores.try_reserve_exact(3), planes.try_reserve_exact(3)]
        {
            list.map_err(|_| Error::OutOfMemory)?;
        }
        let mut blocks = Blocks {
            comp: [(0, 0); 3],
            mcus: (width.div_ceil(8 * hmax), height.div_ceil(8 * vmax)),
        };
        for (ci, c) in frame.iter().enumerate() {
            // A component sampled at half the rate is transformed at twice the size instead
            // of being brought up afterwards, where both axes allow it.
            let mut nc = n;
            while nc < 8 && (hmax * n) % (c.h * nc * 2) == 0 && (vmax * n) % (c.v * nc * 2) == 0 {
                nc *= 2;
            }
            let (wide, high) = (hmax * n / (c.h * nc) == 2, vmax * n / (c.v * nc) == 2);
            let valid =
                ((width * c.h * nc).div_ceil(hmax * 8), (height * c.v * nc).div_ceil(vmax * 8));
            let smooth = n > 1;
            let up = match (wide, high) {
                (false, false) => Up::Same,
                (true, false) if smooth && valid.0 > 2 => Up::WideSmooth,
                (true, false) => Up::WideRepeat,
                (false, true) if smooth => Up::HighSmooth,
                (false, true) => Up::HighRepeat,
                (true, true) if smooth && valid.0 > 2 => Up::BothSmooth,
                (true, true) => Up::BothRepeat,
            };
            // The samples the window reads: its own and, where the component is brought up,
            // one beside.
            let span = |lo: usize, hi: usize, twice: bool, last: usize| {
                if twice {
                    ((lo / 2).saturating_sub(1), ((hi - 1) / 2 + 1).min(last))
                } else {
                    (lo, (hi - 1).min(last))
                }
            };
            let (sx0, sx1) = span(x0, x1, wide, valid.0 - 1);
            let (sy0, sy1) = span(y0, y1, high, valid.1 - 1);
            let cols = (sx0 / nc, sx1 / nc + 1);
            let rows = (sy0 / nc, sy1 / nc + 1);
            blocks.comp[ci] = (
                (width * c.h).div_ceil(hmax).div_ceil(8),
                (height * c.v).div_ceil(vmax).div_ceil(8),
            );
            let held = if streaming { BATCH * c.v } else { rows.1 - rows.0 };
            let mut store = Store::new(nc, cols, rows, held, budget)?;
            if head.progressive && nc > 1 {
                store.track_nonzero(blocks.comp[ci], budget)?;
            }
            let plane_width = (cols.1 - cols.0) * nc;
            let plane_rows = BATCH * c.v * nc + carry;
            planes.push(Plane {
                data: budget.vec(plane_width.checked_mul(plane_rows).ok_or(Error::TooLarge)?)?,
                width: plane_width,
                x0: cols.0 * nc,
                first: rows.0 * nc,
                rows: 0,
                valid,
                up,
            });
            stores.push(store);
            comps.push(Comp { n: nc, v: c.v, cols, rows, quant: [0; 64], latched: false });
        }
        let row_first = comps.iter().map(|c| c.rows.0 / c.v).min().unwrap_or(0);
        let row_end = comps.iter().map(|c| c.rows.1.div_ceil(c.v)).max().unwrap_or(0);
        let mut jpeg = Self {
            color: head.color(),
            head,
            limits: *limits,
            comps,
            blocks,
            next_target: plan.win_y,
            plan,
            stores,
            planes,
            scan: None,
            phase: if streaming { Phase::Streaming } else { Phase::Scans },
            progression: Progression { at: [[-1; 64]; 3] },
            scans: 0,
            row: if streaming { 0 } else { row_first },
            row_end,
        };
        jpeg.begin(&first)?;
        Ok(jpeg)
    }

    /// Starts the scan `sh` states, or steps over one that changes nothing this decode keeps.
    fn begin(&mut self, sh: &ScanHead) -> Result<(), Error> {
        self.scans += 1;
        if self.scans > MAX_SCANS {
            return Err(Error::Unsupported("jpeg: more than 128 scans"));
        }
        self.progression.admit(&self.head, sh)?;
        for &(ci, ..) in &sh.comps[..sh.ncomp] {
            let comp = &mut self.comps[ci];
            if !comp.latched {
                let tq = self.head.comps[ci].tq;
                if !self.head.quant_set[tq] {
                    return Err(Error::Malformed("jpeg: quantization table missing"));
                }
                comp.quant = self.head.quant[tq];
                comp.latched = true;
            }
        }
        // At an eighth a component is its first coefficients: a scan of the others is passed.
        if self.head.progressive && sh.ss > 0 && self.comps[sh.comps[0].0].n == 1 {
            self.head.pos = skip_scan_data(self.head.data, sh.data);
            return Ok(());
        }
        self.scan = Some(Scan::new(&self.head, sh, &self.blocks)?);
        Ok(())
    }

    /// Decodes the next chunk into `out` (rows of `stride` bytes).
    pub(crate) fn step(
        &mut self,
        out: &mut [u8],
        stride: usize,
        bands: &dyn Bands,
        _budget: &mut Budget,
    ) -> Result<Step, Error> {
        match self.phase {
            Phase::Streaming => {
                let (from, to) = (self.row, (self.row + BATCH).min(self.row_end));
                for (store, comp) in self.stores.iter_mut().zip(&self.comps) {
                    store.rebase(from * comp.v);
                }
                let scan = self.scan.as_mut().ok_or(INTERNAL)?;
                let upto = to * scan.rows_per_picture_row(&self.head);
                scan.rows(upto.saturating_sub(scan.row()), &self.head.huff, &mut self.stores)?;
                self.show(from, to, out, stride, bands)
            }
            Phase::Scans => {
                if let Some(scan) = &mut self.scan {
                    scan.rows(SCAN_ROWS, &self.head.huff, &mut self.stores)?;
                    if scan.finished() {
                        self.head.pos = skip_scan_data(self.head.data, scan.position());
                        self.scan = None;
                    }
                    return Ok(Step::More { rows: 0 });
                }
                match self.head.next(&self.limits)? {
                    Next::Scan(sh) => self.begin(&sh)?,
                    Next::End => {
                        // Every component has had its first coefficients at least.
                        if self.progression.at[..self.comps.len()].iter().any(|at| at[0] < 0) {
                            return Err(Error::Malformed("jpeg: a component has no scan"));
                        }
                        self.phase = Phase::Showing;
                    }
                }
                Ok(Step::More { rows: 0 })
            }
            Phase::Showing => {
                let (from, to) = (self.row, (self.row + BATCH).min(self.row_end));
                self.show(from, to, out, stride, bands)
            }
        }
    }

    /// Transforms the picture's MCU rows `from..to` and writes the target rows they complete.
    fn show(
        &mut self,
        from: usize,
        to: usize,
        out: &mut [u8],
        stride: usize,
        bands: &dyn Bands,
    ) -> Result<Step, Error> {
        let Self { comps, planes, stores, plan, .. } = self;
        for ((comp, plane), store) in comps.iter().zip(planes.iter_mut()).zip(stores.iter()) {
            let (b0, b1) = ((from * comp.v).max(comp.rows.0), (to * comp.v).min(comp.rows.1));
            if b1 <= b0 {
                continue;
            }
            if plane.first + plane.rows != b0 * comp.n {
                return Err(INTERNAL);
            }
            let (n, cols, quant) = (comp.n, comp.cols, &comp.quant);
            let (begin, add) = (plane.rows * plane.width, (b1 - b0) * n);
            let rows = plane.data.get_mut(begin..begin + add * plane.width).ok_or(INTERNAL)?;
            if rows.len() < INLINE_BELOW {
                transform(store, quant, n, cols, b0, rows);
            } else {
                let each = (b1 - b0).div_ceil(BANDS);
                bands.run(rows, plane.width * n, each, &|first, chunk| {
                    transform(store, quant, n, cols, b0 + first, chunk);
                });
            }
            plane.rows += add;
        }

        // The picture's rows every component has what it takes for.
        let mut ready = usize::MAX;
        for (comp, plane) in comps.iter().zip(planes.iter()) {
            let have = plane.first + plane.rows;
            if have < comp.rows.1 * comp.n {
                let rows = if plane.up.heightens() { 2 * have.saturating_sub(1) } else { have };
                ready = ready.min(rows);
            }
        }
        let end = plan.win_y + plan.win_h;
        let first = self.next_target;
        let mut upto = first;
        while upto < end && plan.rows_of(upto).1 < ready {
            upto += 1;
        }
        if upto > first {
            let begin = (first - plan.win_y) * stride;
            let stop = ((upto - plan.win_y) * stride).min(out.len());
            let rows = out.get_mut(begin..stop).ok_or(Error::BadRequest)?;
            let view = View { planes: planes.as_slice(), color: self.color, plan };
            let failed = AtomicBool::new(false);
            let paint = |offset: usize, chunk: &mut [u8]| {
                if band(&view, first + offset, chunk, stride).is_err() {
                    failed.store(true, Ordering::Relaxed);
                }
            };
            if (upto - first) * plan.src_cols < INLINE_BELOW {
                paint(0, rows);
            } else {
                bands.run(rows, stride, (upto - first).div_ceil(BANDS), &paint);
            }
            if failed.load(Ordering::Relaxed) {
                return Err(Error::OutOfMemory);
            }
            self.next_target = upto;
        }
        self.row = to;
        if upto == end {
            return Ok(Step::Done);
        }
        if to >= self.row_end {
            return Err(INTERNAL);
        }
        // What the next target row reads stays; the rest is forgotten.
        let y = plan.rows_of(upto).0;
        for plane in planes.iter_mut() {
            plane.release(if plane.up.heightens() { (y / 2).saturating_sub(1) } else { y });
        }
        Ok(Step::More { rows: (upto - plan.win_y) as u32 })
    }
}
