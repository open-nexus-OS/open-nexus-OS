// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one row of a shown picture, composed from the pieces that are there (RFC-0123
//! §3) — pure. A piece decoded at the shown size is copied, run by run; where none covers,
//! the base (the whole picture at some other size) is sampled, so a zoom shows the picture
//! at once and sharpens as its tiles arrive. Shown beyond the picture's own size, its pixels
//! are enlarged here. Without a whole piece nothing is painted: a row is never half a row.
//! Pixels are premultiplied BGRA, as the decoder writes them.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below

use alloc::sync::Arc;

use crate::plan::{decoded, Window};

/// The memory a piece's pixels live in (an app's mapped decode object; a `Vec` in tests).
pub trait Pixels: Send + Sync {
    /// The piece's rows, from its first pixel.
    fn bytes(&self) -> &[u8];
}

impl Pixels for alloc::vec::Vec<u8> {
    fn bytes(&self) -> &[u8] {
        self
    }
}

/// A decoded part of a picture: `window` of the picture brought to `scaled`.
#[derive(Clone)]
pub struct Piece {
    pub scaled: (u32, u32),
    pub window: Window,
    /// Bytes from one row's first pixel to the next row's.
    pub stride: usize,
    pub pixels: Arc<dyn Pixels>,
}

impl Piece {
    /// Whether this is the whole picture at its scale.
    #[must_use]
    pub fn whole(&self) -> bool {
        self.window == (0, 0, self.scaled.0, self.scaled.1)
    }

    /// The bytes its pixels take.
    #[must_use]
    pub fn cost(&self) -> usize {
        self.window.2 as usize * self.window.3 as usize * 4
    }

    fn holds(&self, x: u32, y: u32) -> bool {
        let (wx, wy, ww, wh) = self.window;
        x >= wx && y >= wy && x - wx < ww && y - wy < wh
    }

    /// `n` pixels from `(x, y)` of the scaled picture; `None` when the memory is shorter than
    /// the piece says.
    fn run(&self, x: u32, y: u32, n: usize) -> Option<&[u8]> {
        let at = (y - self.window.1) as usize * self.stride + (x - self.window.0) as usize * 4;
        self.pixels.bytes().get(at..at + n * 4)
    }
}

/// Row `y`, columns `[x0, x1)`, of a picture of size `natural` shown `shown` large, into
/// `out` (`(x1 - x0) * 4` bytes). `false`: no whole piece is there, or the row lies outside —
/// nothing was written.
#[must_use]
pub fn compose(
    pieces: &[Piece],
    natural: (u32, u32),
    shown: (u32, u32),
    y: u32,
    (x0, x1): (u32, u32),
    out: &mut [u8],
) -> bool {
    let Some(base) = pieces.iter().filter(|p| p.whole()).max_by_key(|p| p.scaled.0) else {
        return false;
    };
    if y >= shown.1 || x1 > shown.0 || x0 >= x1 || out.len() < (x1 - x0) as usize * 4 {
        return false;
    }
    let size = decoded(natural, shown);
    let same = size == shown;
    // 16.16 steps from a shown pixel to one of the decoded picture and one of the base.
    let step = |from: u32, to: u32| (u64::from(to) << 16) / u64::from(from.max(1));
    let at = |v: u32, step: u64, last: u32| (((u64::from(v) * step) >> 16) as u32).min(last);
    let (to_size, to_base) = (step(shown.0, size.0), step(shown.0, base.scaled.0));
    let dy = if same { y } else { at(y, step(shown.1, size.1), size.1 - 1) };
    let by = at(y, step(shown.1, base.scaled.1), base.scaled.1 - 1);
    let mut near: Option<&Piece> = None;
    let mut x = x0;
    while x < x1 {
        let dx = if same { x } else { at(x, to_size, size.0 - 1) };
        if !near.is_some_and(|p| p.holds(dx, dy)) {
            near = pieces.iter().find(|p| p.scaled == size && p.holds(dx, dy));
        }
        let o = (x - x0) as usize * 4;
        if let Some(piece) = near {
            // At the shown size a piece is its own rows: the run to its edge, copied.
            let n = if same { (piece.window.0 + piece.window.2).min(x1) - x } else { 1 };
            if let Some(src) = piece.run(dx, dy, n as usize) {
                out[o..o + src.len()].copy_from_slice(src);
                x += n;
                continue;
            }
        }
        let bx = at(x, to_base, base.scaled.0 - 1);
        match base.run(bx, by, 1) {
            Some(src) => out[o..o + 4].copy_from_slice(src),
            None => out[o..o + 4].fill(0),
        }
        x += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    /// A piece whose pixel at `(x, y)` of its scaled picture is `[x, y, tag, 255]`.
    fn piece(scaled: (u32, u32), window: Window, tag: u8) -> Piece {
        let mut bytes = Vec::new();
        for y in window.1..window.1 + window.3 {
            for x in window.0..window.0 + window.2 {
                bytes.extend_from_slice(&[x as u8, y as u8, tag, 255]);
            }
        }
        Piece { scaled, window, stride: window.2 as usize * 4, pixels: Arc::new(bytes) }
    }

    fn row(
        pieces: &[Piece],
        natural: (u32, u32),
        shown: (u32, u32),
        y: u32,
    ) -> Option<Vec<[u8; 4]>> {
        let mut out = alloc::vec![0u8; shown.0 as usize * 4];
        compose(pieces, natural, shown, y, (0, shown.0), &mut out)
            .then(|| out.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect())
    }

    #[test]
    fn a_piece_at_the_shown_size_is_its_own_rows() {
        let whole = piece((8, 4), (0, 0, 8, 4), 1);
        let got = row(&[whole], (80, 40), (8, 4), 2).expect("row");
        assert_eq!(got, (0..8).map(|x| [x, 2, 1, 255]).collect::<Vec<_>>());
    }

    #[test]
    fn tiles_cover_where_they_are_and_the_base_shows_through_elsewhere() {
        // Shown 16 x 8; the base is the picture at 8 x 4; one tile holds columns 4..8.
        let base = piece((8, 4), (0, 0, 8, 4), 1);
        let tile = piece((16, 8), (4, 0, 4, 8), 2);
        let got = row(&[base, tile], (160, 80), (16, 8), 5).expect("row");
        for (x, p) in got.iter().enumerate() {
            if (4..8).contains(&x) {
                assert_eq!(*p, [x as u8, 5, 2, 255], "tile at {x}");
            } else {
                assert_eq!(*p, [(x / 2) as u8, 2, 1, 255], "base at {x}");
            }
        }
    }

    #[test]
    fn shown_beyond_its_size_a_picture_is_enlarged() {
        // A 4 x 2 picture shown 16 x 8: every pixel four wide.
        let whole = piece((4, 2), (0, 0, 4, 2), 1);
        let got = row(&[whole], (4, 2), (16, 8), 7).expect("row");
        assert_eq!(got, (0..16).map(|x| [(x / 4) as u8, 1, 1, 255]).collect::<Vec<_>>());
    }

    #[test]
    fn nothing_is_painted_without_a_whole_piece_or_outside_the_picture() {
        let tile = piece((16, 8), (4, 0, 4, 8), 2);
        assert!(row(&[tile], (160, 80), (16, 8), 0).is_none());
        let whole = piece((8, 4), (0, 0, 8, 4), 1);
        assert!(row(&[whole.clone()], (80, 40), (8, 4), 4).is_none());
        let mut short = [0u8; 4];
        assert!(!compose(&[whole], (80, 40), (8, 4), 0, (0, 8), &mut short));
    }

    #[test]
    fn a_piece_whose_memory_is_short_reads_as_nothing_never_past_it() {
        let mut cut = piece((8, 4), (0, 0, 8, 4), 1);
        cut.pixels = Arc::new(alloc::vec![9u8; 8 * 4 * 2]);
        let got = row(&[cut], (80, 40), (8, 4), 3).expect("row");
        assert!(got.iter().all(|p| *p == [0, 0, 0, 0]));
    }
}
