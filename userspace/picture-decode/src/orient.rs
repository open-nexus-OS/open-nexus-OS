// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a camera stores a photo as its sensor lies and says in EXIF how to turn it
//! (orientation 1 to 8). The decoder's output is in display orientation (RFC-0123 §1): a
//! region asked for on the display is mapped to the stored picture, decoded there, and the
//! decoded rows are turned into the caller's buffer.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (each orientation's corner, a region and its turn agree)

use crate::Rect;

/// Whether `orientation` swaps width and height.
pub(crate) const fn transposes(orientation: u8) -> bool {
    orientation >= 5
}

/// The stored picture's rectangle that shows as `r` on a display of `dw` x `dh`.
pub(crate) const fn to_stored(orientation: u8, r: Rect, dw: u32, dh: u32) -> Rect {
    let (right, bottom) = (dw - r.x - r.w, dh - r.y - r.h);
    match orientation {
        2 => Rect { x: right, y: r.y, w: r.w, h: r.h },
        3 => Rect { x: right, y: bottom, w: r.w, h: r.h },
        4 => Rect { x: r.x, y: bottom, w: r.w, h: r.h },
        5 => Rect { x: r.y, y: r.x, w: r.h, h: r.w },
        6 => Rect { x: r.y, y: right, w: r.h, h: r.w },
        7 => Rect { x: bottom, y: right, w: r.h, h: r.w },
        8 => Rect { x: bottom, y: r.x, w: r.h, h: r.w },
        _ => r,
    }
}

/// Where the stored pixel `(sx, sy)` of a `sw` x `sh` picture shows.
const fn shown_at(orientation: u8, sx: usize, sy: usize, sw: usize, sh: usize) -> (usize, usize) {
    match orientation {
        2 => (sw - 1 - sx, sy),
        3 => (sw - 1 - sx, sh - 1 - sy),
        4 => (sx, sh - 1 - sy),
        5 => (sy, sx),
        6 => (sh - 1 - sy, sx),
        7 => (sh - 1 - sy, sw - 1 - sx),
        8 => (sy, sw - 1 - sx),
        _ => (sx, sy),
    }
}

/// Turns `stored` (`sw` x `sh` pixels, tight rows) into `out` (rows of `stride` bytes).
pub(crate) fn turn(
    orientation: u8,
    stored: &[u8],
    sw: usize,
    sh: usize,
    out: &mut [u8],
    stride: usize,
) {
    for (sy, row) in stored.chunks_exact(sw * 4).take(sh).enumerate() {
        for (sx, px) in row.as_chunks::<4>().0.iter().enumerate() {
            let (dx, dy) = shown_at(orientation, sx, sy, sw, sh);
            let at = dy * stride + dx * 4;
            out[at..at + 4].copy_from_slice(px);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_corner_shows_where_the_orientation_says() {
        // The stored picture is 3 wide, 2 high; its top-left pixel is (0, 0).
        let corner = |o| shown_at(o, 0, 0, 3, 2);
        assert_eq!(corner(1), (0, 0));
        assert_eq!(corner(2), (2, 0));
        assert_eq!(corner(3), (2, 1));
        assert_eq!(corner(4), (0, 1));
        assert_eq!(corner(5), (0, 0));
        // Turned a quarter clockwise the stored top-left is the display's top-right.
        assert_eq!(corner(6), (1, 0));
        assert_eq!(corner(7), (1, 2));
        assert_eq!(corner(8), (0, 2));
    }

    #[test]
    fn a_region_maps_to_the_pixels_its_turn_shows() {
        let (sw, sh) = (7usize, 5usize);
        for o in 1..=8u8 {
            let (dw, dh) = if transposes(o) { (sh, sw) } else { (sw, sh) };
            let shown = Rect { x: 1, y: 2, w: 2, h: 1 };
            let stored = to_stored(o, shown, dw as u32, dh as u32);
            for sy in stored.y..stored.y + stored.h {
                for sx in stored.x..stored.x + stored.w {
                    let (dx, dy) = shown_at(o, sx as usize, sy as usize, sw, sh);
                    assert!(
                        (shown.x..shown.x + shown.w).contains(&(dx as u32))
                            && (shown.y..shown.y + shown.h).contains(&(dy as u32)),
                        "orientation {o}"
                    );
                }
            }
            assert_eq!(stored.w * stored.h, shown.w * shown.h);
        }
    }
}
