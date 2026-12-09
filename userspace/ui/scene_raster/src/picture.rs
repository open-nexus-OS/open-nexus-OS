// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one row of a picture from a file (`ShapeKind::Picture`, RFC-0123 §5). The app's
//! picture store knows what is decoded and where the picture lies in its box
//! (`picture_store::shown_row`: fitted, zoomed, panned, composed from the pieces there); this
//! arm lays the row on the canvas. An opaque picture at full opacity away from the box's
//! round corners is its own bytes, copied; everything else — a picture with alpha, a faded
//! box, a corner row — is blended pixel by pixel. Until a picture's whole is decoded the box
//! paints its own ground: the placeholder the app chose, or nothing.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (`a_picture_from_the_store_*`); the store's own tests

use nexus_layout_types::Rgba8;
use picture_store::{Fit, Phase, View};

use crate::shapes::round_rect_coverage;
use crate::RowCanvas;

/// What a box shows of which picture.
#[derive(Clone, Copy)]
pub(crate) struct Shown {
    pub id: u32,
    pub cover: bool,
    pub zoom: u16,
}

/// Pixels composed per pass (the scratch lives on the painting thread's stack).
const CHUNK: i32 = 256;

/// A premultiplied BGRA pixel as the straight colour `RowCanvas::blend` takes, faded by `op`.
fn straight(px: &[u8], op: u8) -> Rgba8 {
    let a = u32::from(px[3]);
    let un =
        |c: u8| if a == 255 { c } else { ((u32::from(c) * 255 + a / 2) / a.max(1)).min(255) as u8 };
    Rgba8 { r: un(px[2]), g: un(px[1]), b: un(px[0]), a: (a * u32::from(op) / 255) as u8 }
}

/// This row's slice of picture `shown` in the box `(x, y, w, h)` with corner radius `radius`.
pub(crate) fn paint_row(
    canvas: &mut RowCanvas<'_>,
    (x, y, w, h): (i32, i32, i32, i32),
    radius: i32,
    shown: Shown,
    ground: Rgba8,
    op: u8,
) {
    if w <= 0 || h <= 0 || canvas.y < y || canvas.y >= y + h {
        return;
    }
    if picture_store::with(|table| table.phase(shown.id)) != Some(Phase::Shown) {
        // An alpha of 1 is the builder's "no ground": the arm ran, nothing shows.
        if ground.a > 1 {
            canvas.fill_round_rect_row(x, y, w, h, radius, ground);
        }
        return;
    }
    let view = View {
        box_w: w as u32,
        box_h: h as u32,
        fit: if shown.cover { Fit::Cover } else { Fit::Contain },
        zoom: shown.zoom,
    };
    let r = radius.max(0).min(w / 2).min(h / 2);
    let corner = r > 0 && (canvas.y < y + r || canvas.y >= y + h - r);
    let rect = (x as f32, y as f32, w as f32, h as f32);
    let py = canvas.y as f32 + 0.5;
    let row = (canvas.y - y) as u32;
    let (v0, v1) = canvas.visible(x, x + w);
    let mut scratch = [0u8; CHUNK as usize * 4];
    let mut at = v0;
    while at < v1 {
        let end = at.saturating_add(CHUNK).min(v1);
        let cols = ((at - x) as u32, (end - x) as u32);
        if let Some(span) = picture_store::shown_row(shown.id, view, row, cols, &mut scratch) {
            let (a, b) = (x + span.x0 as i32, x + span.x1 as i32);
            let src = &scratch[(a - at) as usize * 4..(b - at) as usize * 4];
            let plain = span.opaque && op == 255 && !corner;
            if !(plain && canvas.copy_run(a, src)) {
                for (xx, px) in
                    (a..b).zip(src.as_chunks::<4>().0.iter()).filter(|(_, px)| px[3] != 0)
                {
                    let c = straight(px, op);
                    if corner {
                        let cov = round_rect_coverage(xx as f32 + 0.5, py, rect, r as f32);
                        canvas.blend_covered(xx, c, cov);
                    } else {
                        canvas.blend(xx, c);
                    }
                }
            }
        }
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::vec::Vec;

    use nexus_layout_types::{Rgba8, ShapeKind};
    use picture_store::{Facts, Piece};

    use crate::tests::boxed;
    use crate::{paint_row, RowCanvas};

    const GROUND: Rgba8 = Rgba8 { r: 10, g: 20, b: 30, a: 255 };

    /// A picture `w` by `h` in the store, its whole decoded at its own size: pixel `(x, y)`
    /// is `[x, y, 7, alpha]` (premultiplied BGRA).
    fn picture(name: &str, (w, h): (u32, u32), alpha: u8) -> u32 {
        let id = picture_store::intern(name);
        let mut bytes = Vec::new();
        for y in 0..h {
            for x in 0..w {
                bytes.extend_from_slice(&[x as u8, y as u8, 7, alpha]);
            }
        }
        picture_store::with(|table| {
            table.set_facts(id, Facts { width: w, height: h, alpha: alpha != 255 });
            table.put(
                id,
                Piece {
                    scaled: (w, h),
                    window: (0, 0, w, h),
                    stride: w as usize * 4,
                    pixels: Arc::new(bytes),
                },
            );
        });
        id
    }

    fn rows(id: u32, zoom: u16, radius: i32, (w, h): (i32, i32)) -> Vec<Vec<[u8; 4]>> {
        let mut b = boxed(2, 1, w, h, radius, GROUND);
        b.visual.shape = ShapeKind::Picture { id, cover: false, zoom };
        (0..h + 2)
            .map(|y| {
                let mut buf = std::vec![0u8; (w as usize + 4) * 4];
                let mut canvas = RowCanvas::new(&mut buf, y, w + 4);
                paint_row(&mut canvas, core::slice::from_ref(&b));
                buf.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2], p[3]]).collect()
            })
            .collect()
    }

    #[test]
    fn a_picture_from_the_store_is_laid_fitted_and_centred_in_its_box() {
        // 8 x 4 in a box 12 x 8 at (2, 1): never enlarged, so centred at (4, 3).
        let got = rows(picture("test:fitted", (8, 4), 255), 100, 0, (12, 8));
        for (y, row) in got.iter().enumerate() {
            for (x, px) in row.iter().enumerate() {
                let inside = (4..12).contains(&x) && (3..7).contains(&y);
                let want = if inside { [(x - 4) as u8, (y - 3) as u8, 7, 255] } else { [0; 4] };
                assert_eq!(*px, want, "at ({x}, {y})");
            }
        }
    }

    #[test]
    fn a_picture_not_decoded_yet_paints_the_boxs_ground() {
        let id = picture_store::intern("test:waiting");
        let got = rows(id, 100, 0, (6, 2));
        assert_eq!(got[1][2], [30, 20, 10, 255]);
        assert_eq!(got[0][2], [0; 4], "above the box");
        // Decoded, the ground is gone: where the picture does not lie, nothing is painted.
        let small = rows(picture("test:small", (2, 1), 255), 100, 0, (6, 2));
        assert_eq!(small[1][2], [0; 4]);
    }

    #[test]
    fn a_zoomed_picture_shows_its_middle_and_alpha_is_blended() {
        // 8 x 4 in a box 4 x 2 is fitted to 4 x 2; at 200 % it is 8 x 4 again, its middle
        // 4 x 2 (from (2, 1)) in the box.
        let got = rows(picture("test:zoomed", (8, 4), 255), 200, 0, (4, 2));
        assert_eq!(got[1][2], [2, 1, 7, 255]);
        assert_eq!(got[2][5], [5, 2, 7, 255]);
        // A half-transparent picture over an empty canvas keeps its premultiplied bytes.
        let glass = rows(picture("test:alpha", (4, 2), 128), 100, 0, (4, 2));
        let px = glass[1][3];
        assert_eq!(px[3], 128);
        assert!(px[0].abs_diff(1) <= 1 && px[2].abs_diff(7) <= 1, "{px:?}");
    }

    #[test]
    fn a_round_boxs_corners_cut_the_picture() {
        let got = rows(picture("test:round", (16, 16), 255), 100, 6, (16, 16));
        assert_eq!(got[1][2][3], 0, "the corner pixel is outside the arc");
        assert_eq!(got[8][2][3], 255, "the edge's middle is the picture");
        assert_eq!(got[1][10][3], 255);
    }
}
