// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: from coefficients to pixels, the part of a JPEG decode that runs on every thread
//! (RFC-0123 §3): blocks are transformed into a component's sample rows, a component sampled
//! at half the rate is brought up to the others — the reference's triangle filter, pinned byte
//! for byte by the conformance corpus — the three are turned into colour, and the scaler pulls
//! the rows it needs. Both stages work in bands of rows that share nothing but what they read.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the JPEG conformance corpus (every sampling, full size and reduced);
//!   tests/conformance.rs (one thread against many); tests/fidelity.rs (windows)

use super::coef::Store;
use super::{idct, Color};
use crate::budget::scratch;
use crate::scale::{ScalePlan, Scaler};
use crate::Error;
use alloc::vec::Vec;

/// How a component's samples become the picture's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Up {
    /// One sample a pixel.
    Same,
    /// Twice as wide: the nearer sample three quarters, the farther one a quarter.
    WideSmooth,
    WideRepeat,
    /// Twice as high.
    HighSmooth,
    HighRepeat,
    /// Twice as wide and as high.
    BothSmooth,
    BothRepeat,
}

impl Up {
    pub(crate) const fn heightens(self) -> bool {
        matches!(self, Self::HighSmooth | Self::HighRepeat | Self::BothSmooth | Self::BothRepeat)
    }
}

/// A component's sample rows: the window's columns, and the rows not yet shown.
pub(crate) struct Plane {
    pub(crate) data: Vec<u8>,
    /// Samples a row.
    pub(crate) width: usize,
    /// The sample column of a row's first byte.
    pub(crate) x0: usize,
    /// The sample row of the first row held, and how many are held.
    pub(crate) first: usize,
    pub(crate) rows: usize,
    /// The samples that are picture (the rest pads the last block).
    pub(crate) valid: (usize, usize),
    pub(crate) up: Up,
}

impl Plane {
    #[inline]
    fn row(&self, row: usize) -> &[u8] {
        let at = (row - self.first) * self.width;
        &self.data[at..at + self.width]
    }

    /// Forgets the rows before `row`.
    pub(crate) fn release(&mut self, row: usize) {
        let drop = row.saturating_sub(self.first).min(self.rows);
        self.data.copy_within(drop * self.width..self.rows * self.width, 0);
        self.first += drop;
        self.rows -= drop;
    }
}

/// Transforms rows of blocks: `out` holds `n` sample rows per block row, the first of them
/// block row `by`.
pub(crate) fn transform(
    store: &Store,
    quant: &[u16; 64],
    n: usize,
    cols: (usize, usize),
    by: usize,
    out: &mut [u8],
) {
    let width = (cols.1 - cols.0) * n;
    for (i, rows) in out.chunks_exact_mut(width * n).enumerate() {
        for bx in cols.0..cols.1 {
            let coefs = store.block(bx, by + i);
            let to = &mut rows[(bx - cols.0) * n..];
            match n {
                8 => idct::full(coefs, quant, to, width),
                4 => idct::half(coefs, quant, to, width),
                2 => idct::quarter(coefs, quant, to, width),
                _ => idct::eighth(coefs, quant, to),
            }
        }
    }
}

/// What a band reads.
pub(crate) struct View<'v> {
    pub(crate) planes: &'v [Plane],
    pub(crate) color: Color,
    pub(crate) plan: &'v ScalePlan,
}

/// Writes the target rows from `first` on into `out` (rows of `stride` bytes).
pub(crate) fn band(
    view: &View<'_>,
    first: usize,
    out: &mut [u8],
    stride: usize,
) -> Result<(), Error> {
    let plan = view.plan;
    let mut scaler = Scaler::new(plan)?;
    let mut lines: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for line in lines.iter_mut().take(view.planes.len()) {
        *line = scratch(plan.src_cols)?;
    }
    for (i, row) in out.chunks_mut(stride).enumerate() {
        scaler.row(plan, first + i, row, |y, native| {
            for (plane, line) in view.planes.iter().zip(&mut lines) {
                upsample(plane, y, plan.src_x0, line);
            }
            colour(view.color, &lines, native);
            Ok(())
        })?;
    }
    Ok(())
}

/// The samples of `plane` under the picture's row `y`, from column `x0` on.
fn upsample(plane: &Plane, y: usize, x0: usize, line: &mut [u8]) {
    let (last_col, last_row) = (plane.valid.0 - 1, plane.valid.1 - 1);
    let px0 = plane.x0;
    let near_row = if plane.up.heightens() { y >> 1 } else { y };
    let near = plane.row(near_row);
    // The row a quarter of the weight comes from: above an even row, below an odd one.
    let far = if y & 1 == 0 { near_row.saturating_sub(1) } else { (near_row + 1).min(last_row) };
    match plane.up {
        Up::Same | Up::HighRepeat => line.copy_from_slice(&near[x0 - px0..][..line.len()]),
        Up::WideRepeat | Up::BothRepeat => {
            for (j, out) in line.iter_mut().enumerate() {
                *out = near[((x0 + j) >> 1) - px0];
            }
        }
        Up::HighSmooth => {
            let far = plane.row(far);
            let bias = 1 + (y & 1) as u32;
            let pairs = near[x0 - px0..].iter().zip(&far[x0 - px0..]);
            for (out, (&n, &f)) in line.iter_mut().zip(pairs) {
                *out = ((3 * u32::from(n) + u32::from(f) + bias) >> 2) as u8;
            }
        }
        Up::WideSmooth => {
            for (j, out) in line.iter_mut().enumerate() {
                let x = x0 + j;
                let i = x >> 1;
                let a = 3 * u32::from(near[i - px0]);
                *out = if x & 1 == 0 {
                    ((a + u32::from(near[i.saturating_sub(1) - px0]) + 1) >> 2) as u8
                } else {
                    ((a + u32::from(near[(i + 1).min(last_col) - px0]) + 2) >> 2) as u8
                };
            }
        }
        Up::BothSmooth => {
            let far = plane.row(far);
            let column = |i: usize| 3 * u32::from(near[i - px0]) + u32::from(far[i - px0]);
            for (j, out) in line.iter_mut().enumerate() {
                let x = x0 + j;
                let i = x >> 1;
                *out = if x & 1 == 0 {
                    ((3 * column(i) + column(i.saturating_sub(1)) + 8) >> 4) as u8
                } else {
                    ((3 * column(i) + column((i + 1).min(last_col)) + 7) >> 4) as u8
                };
            }
        }
    }
}

/// The components' samples as premultiplied BGRA (opaque).
fn colour(color: Color, lines: &[Vec<u8>; 3], out: &mut [u8]) {
    let limit = |v: i32| v.clamp(0, 255) as u8;
    match color {
        Color::Gray => {
            for (px, &y) in out.as_chunks_mut::<4>().0.iter_mut().zip(&lines[0]) {
                px.copy_from_slice(&[y, y, y, 255]);
            }
        }
        Color::Rgb => {
            let rest = lines[1].iter().zip(&lines[2]);
            for ((px, &r), (&g, &b)) in
                out.as_chunks_mut::<4>().0.iter_mut().zip(&lines[0]).zip(rest)
            {
                px.copy_from_slice(&[b, g, r, 255]);
            }
        }
        Color::YCbCr => {
            // The reference's 16-bit fixed point: 1.402, 0.34414, 0.71414, 1.772.
            let chroma = lines[1].iter().zip(&lines[2]);
            for ((px, &y), (&cb, &cr)) in
                out.as_chunks_mut::<4>().0.iter_mut().zip(&lines[0]).zip(chroma)
            {
                let (y, cb, cr) = (i32::from(y), i32::from(cb) - 128, i32::from(cr) - 128);
                let r = y + ((91_881 * cr + 32_768) >> 16);
                let g = y + ((-22_554 * cb - 46_802 * cr + 32_768) >> 16);
                let b = y + ((116_130 * cb + 32_768) >> 16);
                px.copy_from_slice(&[limit(b), limit(g), limit(r), 255]);
            }
        }
    }
}
