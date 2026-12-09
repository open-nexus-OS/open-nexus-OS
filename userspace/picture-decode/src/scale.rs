// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the area average that brings a decoded region to its target size (RFC-0123 §1).
//! A target pixel is the mean of the source pixels it covers, each weighted by the part of it
//! that lies inside — exact for any ratio of one and above, in integers. A picture is never
//! enlarged here.
//!
//! A plan scales the whole picture and yields a **window** of the result: the columns and rows
//! a caller asks for. Two windows side by side are cut from the same scaled picture, so tiles
//! meet without a seam whatever the ratio.
//!
//! The work is pulled row by row: [`Scaler::row`] asks its source for the native rows a target
//! row covers (in ascending order, each once — the row two target rows share is kept), reduces
//! each horizontally to 8.8 fixed point and accumulates vertically. Where source and target are
//! the same size the source writes into the output row itself.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (a constant stays constant, means of blocks, bands equal
//!   the whole); tests/fidelity.rs

use crate::budget::scratch;
use crate::{Error, Rect};
use alloc::vec::Vec;

/// One source pixel's share: `near` of its weight to target `to`, the rest to `to + 1`.
#[derive(Clone, Copy, Default)]
struct Tap {
    to: u32,
    near: u16,
    far: u16,
}

/// The horizontal map of a scale, built once and shared by every band.
pub(crate) struct ScalePlan {
    pub(crate) src_w: usize,
    pub(crate) src_h: usize,
    pub(crate) dst_w: usize,
    pub(crate) dst_h: usize,
    /// The window of the scaled picture that is written: its first row, its columns and rows
    /// (its first column is in the taps).
    pub(crate) win_y: usize,
    pub(crate) win_w: usize,
    pub(crate) win_h: usize,
    /// The source columns the window covers: the first, and how many.
    pub(crate) src_x0: usize,
    pub(crate) src_cols: usize,
    /// One per covered source column, its targets counted from the window's first column.
    taps: Vec<Tap>,
    /// `2^40 / src_w`: turns a horizontal sum into 8.8 fixed point.
    recip_x: u64,
    /// `2^32 / src_h`.
    recip_y: u64,
    opaque: bool,
}

impl ScalePlan {
    /// A plan from `src` to `dst` that yields `window` of the result; `dst` is at most `src`
    /// on both axes, neither is empty, and the window lies inside `dst`.
    pub(crate) fn new(
        src: (usize, usize),
        dst: (usize, usize),
        window: Rect,
        opaque: bool,
    ) -> Result<Self, Error> {
        let (src_w, src_h) = src;
        let (dst_w, dst_h) = dst;
        let (win_x, win_y) = (window.x as usize, window.y as usize);
        let (win_w, win_h) = (window.w as usize, window.h as usize);
        if dst_w == 0
            || dst_h == 0
            || dst_w > src_w
            || dst_h > src_h
            || src_w > 32768
            || src_h > 32768
        {
            return Err(Error::BadRequest);
        }
        if win_w == 0 || win_h == 0 || win_x + win_w > dst_w || win_y + win_h > dst_h {
            return Err(Error::BadRequest);
        }
        let src_x0 = win_x * src_w / dst_w;
        let src_cols = ((win_x + win_w) * src_w).div_ceil(dst_w) - src_x0;
        let mut taps = Vec::new();
        if dst_w != src_w {
            taps = scratch::<Tap>(src_cols)?;
            for (i, tap) in taps.iter_mut().enumerate() {
                // In units of 1/dst_w of a source pixel: source x covers [x*dst_w, (x+1)*dst_w),
                // target t covers [t*src_w, (t+1)*src_w).
                let start = (src_x0 + i) * dst_w;
                let to = start / src_w;
                let near = ((to + 1) * src_w).min(start + dst_w) - start;
                let far = dst_w - near;
                // A share that falls beside the window is dropped.
                *tap = if to < win_x {
                    Tap { to: 0, near: far as u16, far: 0 }
                } else if to + 1 == win_x + win_w {
                    Tap { to: (to - win_x) as u32, near: near as u16, far: 0 }
                } else {
                    Tap { to: (to - win_x) as u32, near: near as u16, far: far as u16 }
                };
            }
        }
        Ok(Self {
            src_w,
            src_h,
            dst_w,
            dst_h,
            win_y,
            win_w,
            win_h,
            src_x0,
            src_cols,
            taps,
            recip_x: (1u64 << 40) / src_w as u64,
            recip_y: (1u64 << 32) / src_h as u64,
            opaque,
        })
    }

    /// Whether the scale changes nothing.
    pub(crate) const fn identity(&self) -> bool {
        self.src_w == self.dst_w && self.src_h == self.dst_h
    }

    /// The source rows the window covers: the first, and the one past the last.
    pub(crate) const fn src_rows(&self) -> (usize, usize) {
        (self.rows_of(self.win_y).0, self.rows_of(self.win_y + self.win_h - 1).1 + 1)
    }

    /// The native rows target row `t` (of the whole scaled picture) covers, first and last.
    pub(crate) const fn rows_of(&self, t: usize) -> (usize, usize) {
        if self.src_h == self.dst_h {
            return (t, t);
        }
        let first = t * self.src_h / self.dst_h;
        let last = ((t + 1) * self.src_h - 1) / self.dst_h;
        (first, last)
    }
}

/// One band's accumulators over a shared plan.
pub(crate) struct Scaler {
    native: Vec<u8>,
    sums: Vec<u32>,
    /// The horizontally reduced row `kept` (8.8 fixed point per channel).
    reduced: Vec<u16>,
    kept: usize,
    acc: Vec<u64>,
}

impl Scaler {
    pub(crate) fn new(plan: &ScalePlan) -> Result<Self, Error> {
        if plan.identity() {
            return Ok(Self {
                native: Vec::new(),
                sums: Vec::new(),
                reduced: Vec::new(),
                kept: usize::MAX,
                acc: Vec::new(),
            });
        }
        Ok(Self {
            native: scratch(plan.src_cols * 4)?,
            sums: scratch(plan.win_w * 4)?,
            reduced: scratch(plan.win_w * 4)?,
            kept: usize::MAX,
            acc: scratch(plan.win_w * 4)?,
        })
    }

    /// Writes the window's part of target row `t` into `out` (`win_w * 4` bytes, BGRA
    /// premultiplied). `source` fills the covered columns of a native row (`src_cols * 4` bytes,
    /// from column `src_x0`) by the row's number.
    pub(crate) fn row(
        &mut self,
        plan: &ScalePlan,
        t: usize,
        out: &mut [u8],
        mut source: impl FnMut(usize, &mut [u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let out = &mut out[..plan.win_w * 4];
        if plan.identity() {
            return source(t, out);
        }
        let (first, last) = plan.rows_of(t);
        self.acc.fill(0);
        for n in first..=last {
            if self.kept != n {
                source(n, &mut self.native)?;
                self.reduce(plan);
                self.kept = n;
            }
            // In units of 1/dst_h of a native row.
            let top = (n * plan.dst_h).max(t * plan.src_h);
            let bottom = ((n + 1) * plan.dst_h).min((t + 1) * plan.src_h);
            let weight = (bottom - top) as u64;
            for (acc, &value) in self.acc.iter_mut().zip(&self.reduced) {
                *acc += weight * u64::from(value);
            }
        }
        // acc = sum(weight * value * 256), the weights summing to src_h.
        for (px, acc) in
            out.as_chunks_mut::<4>().0.iter_mut().zip(self.acc.as_chunks::<4>().0.iter())
        {
            for c in 0..4 {
                px[c] = ((acc[c] * plan.recip_y + (1 << 39)) >> 40).min(255) as u8;
            }
            if plan.opaque {
                px[3] = 255;
            }
        }
        Ok(())
    }

    /// `native` reduced to the target's width, 8.8 fixed point.
    fn reduce(&mut self, plan: &ScalePlan) {
        if plan.dst_w == plan.src_w {
            for (r, &v) in self.reduced.iter_mut().zip(&self.native) {
                *r = u16::from(v) << 8;
            }
            return;
        }
        self.sums.fill(0);
        let channels = if plan.opaque { 3 } else { 4 };
        for (px, tap) in self.native.as_chunks::<4>().0.iter().zip(&plan.taps) {
            let at = tap.to as usize * 4;
            let near = u32::from(tap.near);
            for (sum, &value) in self.sums[at..at + channels].iter_mut().zip(px) {
                *sum += near * u32::from(value);
            }
            if tap.far != 0 {
                let far = u32::from(tap.far);
                for (sum, &value) in self.sums[at + 4..at + 4 + channels].iter_mut().zip(px) {
                    *sum += far * u32::from(value);
                }
            }
        }
        // A sum is at most 255 * src_w; times 2^40 / src_w it is the value in 8.8 above bit 32.
        for (r, &sum) in self.reduced.iter_mut().zip(&self.sums) {
            *r = ((u64::from(sum) * plan.recip_x + (1 << 31)) >> 32).min(0xFF00) as u16;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        src: (usize, usize),
        dst: (usize, usize),
        px: impl Fn(usize, usize) -> [u8; 4],
    ) -> Vec<u8> {
        let whole = Rect { x: 0, y: 0, w: dst.0 as u32, h: dst.1 as u32 };
        let plan = ScalePlan::new(src, dst, whole, false).unwrap();
        let mut scaler = Scaler::new(&plan).unwrap();
        let mut out = alloc::vec![0u8; dst.0 * dst.1 * 4];
        for (t, row) in out.chunks_exact_mut(dst.0 * 4).enumerate() {
            scaler
                .row(&plan, t, row, |n, native| {
                    for (x, p) in native.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        p.copy_from_slice(&px(x, n));
                    }
                    Ok(())
                })
                .unwrap();
        }
        out
    }

    #[test]
    fn a_constant_picture_stays_constant_at_every_ratio() {
        for dst in [(1, 1), (3, 2), (7, 5), (16, 9), (31, 17), (33, 19)] {
            let out = run((33, 19), dst, |_, _| [200, 100, 50, 255]);
            assert!(out.as_chunks::<4>().0.iter().all(|p| *p == [200, 100, 50, 255]), "{dst:?}");
        }
    }

    #[test]
    fn halving_is_the_mean_of_each_two_by_two_block() {
        let out = run((4, 4), (2, 2), |x, y| [(x * 40 + y * 10) as u8, 0, 255, 128]);
        // Block (0,0): values 0, 40, 10, 50 -> 25.
        assert_eq!(out[0], 25);
        // Block (1,1): values 100, 140, 110, 150 -> 125.
        assert_eq!(out[(2 + 1) * 4], 125);
        assert_eq!(out[2], 255);
        assert_eq!(out[3], 128);
    }

    #[test]
    fn a_fractional_ratio_weights_the_shared_pixel() {
        // 3 -> 2: target 0 covers source 0 whole and half of source 1.
        let out = run((3, 1), (2, 1), |x, _| [[30, 90, 150][x], 0, 0, 255]);
        assert_eq!(out[0], 50);
        assert_eq!(out[4], 130);
    }

    #[test]
    fn a_band_started_in_the_middle_equals_the_whole() {
        let px = |x: usize, y: usize| [(x * 7 + y * 13) as u8, (x * 3) as u8, (y * 5) as u8, 255];
        let whole = run((50, 40), (17, 11), px);
        let plan =
            ScalePlan::new((50, 40), (17, 11), Rect { x: 0, y: 0, w: 17, h: 11 }, false).unwrap();
        let mut scaler = Scaler::new(&plan).unwrap();
        let mut row = [0u8; 17 * 4];
        for t in 6..11 {
            scaler
                .row(&plan, t, &mut row, |n, native| {
                    for (x, p) in native.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        p.copy_from_slice(&px(x, n));
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(&whole[t * 17 * 4..(t + 1) * 17 * 4], &row[..]);
        }
    }

    #[test]
    fn windows_side_by_side_are_the_whole_cut_in_pieces() {
        let px = |x: usize, y: usize| [(x * 7 + y * 13) as u8, (x * 3) as u8, (y * 5) as u8, 255];
        for (src, dst) in [((50, 40), (17, 11)), ((50, 40), (50, 40)), ((64, 9), (33, 9))] {
            let whole = run(src, dst, px);
            // Windows of odd sizes that tile the result.
            let (cut_x, cut_y) = (dst.0 / 3 + 1, dst.1 / 2);
            for (x, y, w, h) in [
                (0, 0, cut_x, cut_y),
                (cut_x, 0, dst.0 - cut_x, cut_y),
                (0, cut_y, cut_x, dst.1 - cut_y),
                (cut_x, cut_y, dst.0 - cut_x, dst.1 - cut_y),
            ] {
                let window = Rect { x: x as u32, y: y as u32, w: w as u32, h: h as u32 };
                let plan = ScalePlan::new(src, dst, window, false).unwrap();
                let mut scaler = Scaler::new(&plan).unwrap();
                let mut row = alloc::vec![0u8; w * 4];
                for t in y..y + h {
                    scaler
                        .row(&plan, t, &mut row, |n, native| {
                            assert_eq!(native.len(), plan.src_cols * 4);
                            for (i, p) in native.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                                p.copy_from_slice(&px(plan.src_x0 + i, n));
                            }
                            Ok(())
                        })
                        .unwrap();
                    let at = (t * dst.0 + x) * 4;
                    assert_eq!(&whole[at..at + w * 4], &row[..], "{src:?} {dst:?} {window:?}");
                }
            }
        }
    }

    #[test]
    fn test_reject_an_enlarging_scale() {
        let one = Rect { x: 0, y: 0, w: 1, h: 1 };
        assert!(ScalePlan::new((10, 10), (11, 10), one, false).is_err());
        assert!(ScalePlan::new((10, 10), (0, 10), one, false).is_err());
        // A window that leaves the scaled picture.
        assert!(ScalePlan::new((10, 10), (5, 5), Rect { x: 4, y: 0, w: 2, h: 1 }, false).is_err());
    }
}
