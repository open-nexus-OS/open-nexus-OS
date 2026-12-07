// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: where a component's coefficients wait between the entropy stage and the inverse
//! transform. A store keeps the blocks of the window only — its block columns, and either the
//! rows of one batch (a picture decoded in one pass) or the window's rows (a picture whose
//! scans come one after the other) — and of each block only the coefficients its transform
//! size reads: all at full size, 25 at a quarter, one at an eighth (RFC-0123 §2).
//!
//! A progressive picture's refinement scans ask of every coefficient of every block whether it
//! is nonzero yet; that one bit each is kept for the whole component, whatever is kept beside.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; the JPEG conformance corpus; tests/fidelity.rs (windows)

use super::idct::QUARTER_LINES;
use super::ZIGZAG;
use crate::budget::Budget;
use crate::Error;
use alloc::vec::Vec;

/// A coefficient that is not kept (in [`layout`]'s own terms).
const NONE: u8 = 0xFF;

/// Where each coefficient of the zigzag is kept in a block of transform size `n`, and how
/// many places a block's transform reads. A coefficient that is not kept goes to the place
/// after them: the entropy stage stores every value it decodes and asks nothing.
fn layout(n: usize) -> ([u8; 64], usize) {
    let mut slots = [NONE; 64];
    for (k, &natural) in ZIGZAG.iter().enumerate() {
        let (row, col) = (usize::from(natural) / 8, usize::from(natural) % 8);
        slots[k] = match n {
            // The half-size transform reads neither row 4 nor column 4.
            4 if row == 4 || col == 4 => NONE,
            8 | 4 => natural,
            2 => {
                let place = |line| QUARTER_LINES.iter().position(|&l| l == line);
                match (place(row), place(col)) {
                    (Some(r), Some(c)) => (r * 5 + c) as u8,
                    _ => NONE,
                }
            }
            _ if k == 0 => 0,
            _ => NONE,
        };
    }
    let len = [1, 25, 64, 64][n.trailing_zeros() as usize];
    (slots.map(|slot| if slot == NONE { len as u8 } else { slot }), len)
}

/// One component's kept coefficients.
pub(crate) struct Store {
    /// The kept block columns: the first, and how many.
    bx0: usize,
    cols: usize,
    /// The block rows that are ever kept: the first, and the one past the last.
    row0: usize,
    row1: usize,
    /// The block rows held now: the first, and how many.
    base: usize,
    rows: usize,
    /// Places per block its transform reads; one more is held for what is not kept.
    len: usize,
    slots: [u8; 64],
    /// Whether a coefficient beside the first is kept.
    pub(crate) keeps_ac: bool,
    coefs: Vec<i16>,
    /// One word per block of the whole component: bit `k` says coefficient `k` is nonzero.
    mask: Vec<u64>,
    mask_w: usize,
}

/// A block a scan decodes into: its places and the map from the zigzag to them.
pub(crate) type Target<'s> = (&'s mut [i16], &'s [u8; 64]);

impl Store {
    /// A store for blocks of transform size `n` over the columns `cols` and the rows `keep`
    /// (first, one past the last), holding `rows` rows at a time.
    pub(crate) fn new(
        n: usize,
        cols: (usize, usize),
        keep: (usize, usize),
        rows: usize,
        budget: &mut Budget,
    ) -> Result<Self, Error> {
        let (slots, len) = layout(n);
        let count = cols.1 - cols.0;
        let total = count.checked_mul(rows).and_then(|b| b.checked_mul(len + 1));
        Ok(Self {
            bx0: cols.0,
            cols: count,
            row0: keep.0,
            row1: keep.1,
            base: keep.0,
            rows,
            len,
            slots,
            keeps_ac: len > 1,
            coefs: budget.vec(total.ok_or(Error::TooLarge)?)?,
            mask: Vec::new(),
            mask_w: 0,
        })
    }

    /// Adds the nonzero bits of a component of `blocks` (columns, rows).
    pub(crate) fn track_nonzero(
        &mut self,
        blocks: (usize, usize),
        budget: &mut Budget,
    ) -> Result<(), Error> {
        self.mask = budget.vec(blocks.0.checked_mul(blocks.1).ok_or(Error::TooLarge)?)?;
        self.mask_w = blocks.0;
        Ok(())
    }

    /// Holds the rows from `base` on, all coefficients zero.
    pub(crate) fn rebase(&mut self, base: usize) {
        self.base = base;
        if base < self.row1 && base + self.rows > self.row0 {
            self.coefs.fill(0);
        }
    }

    fn at(&self, bx: usize, by: usize) -> Option<usize> {
        let kept = bx >= self.bx0
            && bx - self.bx0 < self.cols
            && by >= self.row0.max(self.base)
            && by < self.row1
            && by - self.base < self.rows;
        kept.then(|| ((by - self.base) * self.cols + (bx - self.bx0)) * (self.len + 1))
    }

    /// The block at (`bx`, `by`) to decode into, if it is kept.
    pub(crate) fn target(&mut self, bx: usize, by: usize) -> Option<Target<'_>> {
        let at = self.at(bx, by)?;
        Some((&mut self.coefs[at..=at + self.len], &self.slots))
    }

    /// The block's nonzero bits, and the block itself if it is kept.
    pub(crate) fn tracked(
        &mut self,
        bx: usize,
        by: usize,
    ) -> Option<(&mut u64, Option<Target<'_>>)> {
        let at = self.at(bx, by);
        let len = self.len;
        let Self { mask, mask_w, coefs, slots, .. } = self;
        if bx >= *mask_w {
            return None;
        }
        let bits = mask.get_mut(by * *mask_w + bx)?;
        Some((bits, at.map(|at| (&mut coefs[at..=at + len], &*slots))))
    }

    /// A kept block's coefficients, as its transform reads them.
    pub(crate) fn block(&self, bx: usize, by: usize) -> &[i16] {
        match self.at(bx, by) {
            Some(at) => &self.coefs[at..at + self.len],
            None => &[0; 64][..self.len],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_keeps_what_its_transform_reads() {
        let (full, len) = layout(8);
        assert_eq!((len, full[2], full[63]), (64, 8, 63));
        let (half, len) = layout(4);
        // Zigzag 10 is row 4, column 0.
        assert_eq!((len, half[10], half[1]), (64, 64, 1));
        let (quarter, len) = layout(2);
        // Zigzag 1 is (0, 1), zigzag 3 is (2, 0), zigzag 63 is (7, 7).
        assert_eq!((len, quarter[1], quarter[3], quarter[63]), (25, 1, 25, 24));
        assert_eq!(quarter.iter().filter(|&&s| s != 25).count(), 25);
        let (eighth, len) = layout(1);
        assert_eq!((len, eighth[0], eighth[1]), (1, 0, 1));
    }

    #[test]
    fn only_the_window_is_kept() {
        let mut budget = Budget::new(1 << 20);
        let mut store = Store::new(8, (2, 5), (4, 9), 2, &mut budget).unwrap();
        store.rebase(4);
        assert!(store.target(1, 4).is_none());
        assert!(store.target(5, 4).is_none());
        assert!(store.target(2, 3).is_none());
        store.target(4, 5).unwrap().0[7] = 9;
        assert_eq!(store.block(4, 5)[7], 9);
        // Row 6 is of a later batch.
        assert!(store.target(2, 6).is_none());
        store.rebase(6);
        assert_eq!(store.block(4, 7)[7], 0);
        assert!(store.target(2, 5).is_none());
    }
}
