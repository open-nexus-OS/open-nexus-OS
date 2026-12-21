// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The plane-art arm (`ShapeKind::Planes`): a baked art of per-role coverage planes, coloured
//! per layer at paint time (the app-icon styles, the folder colour). Nearest-sampled onto the
//! box like a sprite; each pixel is ONE source-over of the composed layers
//! (`nexus-paint-kernels::planes`), so a styled icon costs a pixel of work per pixel, never a
//! layer per pixel on the canvas. A layer's gradient is taken at the art's own row, the row the
//! bake's self-check composes.

use nexus_layout_types::{PlaneArt, Rgba8};
use nexus_paint_kernels::planes::{faded, lay_premul, planes_pixel, PlaneLayer, MAX_LAYERS};

use crate::RowCanvas;

/// `top → bottom` at source row `sy` of `sh`, per channel at the row's centre.
fn row_colour(top: Rgba8, bottom: Rgba8, sy: i32, sh: i32) -> [u8; 4] {
    let (num, den) = (2 * sy + 1, 2 * sh);
    let ch = |a: u8, b: u8| {
        let (a, b) = (i32::from(a), i32::from(b));
        (a + ((b - a) * num + den / 2 * (b - a).signum()) / den).clamp(0, 255) as u8
    };
    [ch(top.b, bottom.b), ch(top.g, bottom.g), ch(top.r, bottom.r), ch(top.a, bottom.a)]
}

/// Paints the canvas row's slice of `art` fitted to the box `(x, y, w, h)` at `opacity`.
/// A malformed art (a layer naming a plane the coverage does not hold, more planes than the
/// kernel composes) paints nothing.
pub(crate) fn paint_row(
    canvas: &mut RowCanvas<'_>,
    art: &PlaneArt,
    (x, y, w, h): (i32, i32, i32, i32),
    opacity: u8,
) {
    let (sw, sh) = (i32::from(art.w), i32::from(art.h));
    let n = (sw * sh) as usize;
    if n == 0 || w <= 0 || h <= 0 || opacity == 0 {
        return;
    }
    let planes = art.coverage.len() / n;
    let used = art.used();
    if planes > MAX_LAYERS || used.iter().any(|l| usize::from(l.plane) >= planes) {
        return;
    }
    let sy = ((canvas.y - y).clamp(0, h - 1) as i64 * sh as i64 / h as i64)
        .clamp(0, (sh - 1) as i64) as i32;
    let mut layers = [PlaneLayer { plane: 0, bgra: [0; 4], starts_group: false }; MAX_LAYERS];
    for (out, l) in layers.iter_mut().zip(used) {
        let bgra = row_colour(l.top, l.bottom, sy, sh);
        *out = PlaneLayer { plane: l.plane, bgra, starts_group: l.starts_group };
    }
    let layers = &layers[..used.len()];
    let (x0, x1) = canvas.visible(x.max(0), (x + w).min(canvas.width));
    let row = (sy * sw) as usize;
    // Arts are baked at their drawn sizes: 1:1 reads each plane row as one run (below); any
    // other box samples nearest.
    let column =
        |px: i32| ((px - x) as i64 * sw as i64 / w as i64).clamp(0, (sw - 1) as i64) as usize;
    // Neighbours mostly weigh alike (the tile's inside, a symbol's flat stroke): each pixel's
    // weights are packed into one key, plane row by plane row, and the last composition is
    // reused for an equal key — a row composes once per change, not once per pixel.
    let mut memo: (u64, [u8; 4]) = (0, [0; 4]);
    let mut keys = [0u64; CHUNK];
    let mut px0 = x0;
    while px0 < x1 {
        let len = ((x1 - px0) as usize).min(CHUNK);
        keys[..len].fill(0);
        for p in 0..planes {
            let plane = &art.coverage[p * n + row..p * n + row + sw as usize];
            let shift = 8 * p;
            match plane.get((px0 - x) as usize..).filter(|_| sw == w) {
                Some(run) => {
                    for (key, wt) in keys[..len].iter_mut().zip(run) {
                        *key |= u64::from(*wt) << shift;
                    }
                }
                None => {
                    for (k, key) in keys[..len].iter_mut().enumerate() {
                        *key |= u64::from(plane[column(px0 + k as i32)]) << shift;
                    }
                }
            }
        }
        // Runs of equal keys: composed once, an opaque run copied, a partial one laid pixel by
        // pixel; a clear run (outside the art) is skipped.
        let mut k = 0;
        while k < len {
            let key = keys[k];
            let end = keys[k..len].iter().position(|&e| e != key).map_or(len, |r| k + r);
            if key != 0 {
                if key != memo.0 {
                    let weights: [u8; MAX_LAYERS] =
                        core::array::from_fn(|p| (key >> (8 * p)) as u8);
                    memo = (key, faded(planes_pixel(&weights[..planes], layers), opacity));
                }
                lay_run(canvas, px0 + k as i32, end - k, memo.1);
            }
            k = end;
        }
        px0 += len as i32;
    }
}

/// `src` (premultiplied) laid over `n` pixels from model-x `px` on.
fn lay_run(canvas: &mut RowCanvas<'_>, px: i32, n: usize, src: [u8; 4]) {
    if src[3] == 0 {
        return;
    }
    let b0 = (px - canvas.shift_x) as usize * 4;
    match canvas.buf.get_mut(b0..b0 + 4 * n) {
        // `visible` keeps the span inside the row and the scissor.
        Some(dst) if canvas.round.is_none() && src[3] == 255 => {
            for d in dst.as_chunks_mut::<4>().0 {
                *d = src;
            }
        }
        Some(dst) if canvas.round.is_none() => {
            for d in dst.as_chunks_mut::<4>().0 {
                lay_premul(d, src);
            }
        }
        // A rounded clip takes its coverage in `blend`: hand it the straight colour.
        _ => {
            let a = u32::from(src[3]);
            let un = |c: u8| ((u32::from(c) * 255 + a / 2) / a) as u8;
            let c = Rgba8::new(un(src[2]), un(src[1]), un(src[0]), src[3]);
            for i in 0..n as i32 {
                canvas.blend(px + i, c);
            }
        }
    }
}

/// Pixels keyed per pass (a stack array; any row width is walked in such chunks).
const CHUNK: usize = 64;

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_layout_types::{PlaneLayerSpec, MAX_PLANE_LAYERS};

    static COVERAGE: [u8; 8] = [
        // plane 0 (2×2): full, half, full, none
        255, 128, 255, 0, //
        // plane 1: none, none, full, none
        0, 0, 255, 0,
    ];

    fn art(layers: &[PlaneLayerSpec]) -> PlaneArt {
        let mut out = [PlaneLayerSpec::EMPTY; MAX_PLANE_LAYERS];
        out[..layers.len()].copy_from_slice(layers);
        PlaneArt { w: 2, h: 2, coverage: &COVERAGE, layers: out, len: layers.len() as u8 }
    }

    const RED: Rgba8 = Rgba8::new(255, 0, 0, 255);
    const BLUE: Rgba8 = Rgba8::new(0, 0, 255, 255);

    fn paint(art: &PlaneArt, row: i32, opacity: u8) -> [u8; 8] {
        let mut buf = [0u8; 8];
        let mut canvas = RowCanvas::new(&mut buf, row, 2);
        paint_row(&mut canvas, art, (0, 0, 2, 2), opacity);
        buf
    }

    #[test]
    fn planes_paint_each_layer_in_its_colour_and_groups_lay_over() {
        let layers = [
            PlaneLayerSpec { plane: 0, top: RED, bottom: RED, starts_group: true },
            PlaneLayerSpec { plane: 1, top: BLUE, bottom: BLUE, starts_group: true },
        ];
        let a = art(&layers);
        // Row 0: red, then half red.
        assert_eq!(paint(&a, 0, 255), [0, 0, 255, 255, 0, 0, 128, 128]);
        // Row 1: blue over red = blue; nothing in the second pixel.
        assert_eq!(paint(&a, 1, 255), [255, 0, 0, 255, 0, 0, 0, 0]);
        // Faded to half: half the colour, half the alpha.
        assert_eq!(paint(&a, 0, 128), [0, 0, 128, 128, 0, 0, 64, 64]);
    }

    #[test]
    fn a_layer_gradient_is_taken_at_the_art_row() {
        let layers = [PlaneLayerSpec { plane: 0, top: RED, bottom: BLUE, starts_group: true }];
        let a = art(&layers);
        let top = paint(&a, 0, 255);
        let bottom = paint(&a, 1, 255);
        assert_eq!(top[..4], [64, 0, 191, 255], "a quarter of the way at the first row's centre");
        assert_eq!(bottom[..4], [191, 0, 64, 255], "three quarters at the last");
    }

    #[test]
    fn test_reject_planes_layer_past_the_coverage() {
        let layers = [PlaneLayerSpec { plane: 2, top: RED, bottom: RED, starts_group: true }];
        assert_eq!(paint(&art(&layers), 0, 255), [0; 8], "a malformed art paints nothing");
        let short = PlaneArt { coverage: &COVERAGE[..3], ..art(&layers[..0]) };
        assert_eq!(paint(&short, 0, 255), [0; 8]);
    }

    /// A 2×2 art drawn into a 4×4 box samples nearest (each art pixel covers 2×2); under a
    /// rounded clip the corner pixels take the clip's coverage and the straight rows stay exact.
    #[test]
    fn planes_honour_opacity_clip_and_nearest_sampling() {
        let layers = [PlaneLayerSpec { plane: 0, top: RED, bottom: RED, starts_group: true }];
        let a = art(&layers);
        let paint4 = |row: i32, clip: Option<crate::RoundClip>| {
            let mut buf = [0u8; 16];
            let mut canvas = RowCanvas::new(&mut buf, row, 4);
            if let Some((cols, soft)) = clip.and_then(|c| c.row(row)) {
                canvas.clip_x = Some(cols);
                canvas.round = soft;
            }
            paint_row(&mut canvas, &a, (0, 0, 4, 4), 255);
            buf
        };
        let full = [0, 0, 255, 255];
        let half = [0, 0, 128, 128];
        let open = paint4(0, None);
        assert_eq!(open[..8], [full, full].concat()[..], "art column 0 over two pixels");
        assert_eq!(open[8..], [half, half].concat()[..], "art column 1 over two pixels");
        let low = paint4(2, None);
        assert_eq!(low[..8], [full, full].concat()[..], "art row 1 from box row 2 on");
        assert_eq!(low[8..], [0u8; 8], "plane 0 is clear at art (1, 1)");

        let clip = Some(crate::RoundClip { x: 0, y: 0, w: 4, h: 4, radius: 1 });
        let corner = paint4(0, clip);
        assert!(corner[3] < open[3], "the corner pixel takes the clip's coverage: {corner:?}");
        assert_eq!(paint4(2, clip), paint4(2, None), "a straight row of the clip is exact");
        // Faded and nearest at once: the half opacity halves the 2×2 block.
        let mut buf = [0u8; 16];
        let mut canvas = RowCanvas::new(&mut buf, 0, 4);
        paint_row(&mut canvas, &a, (0, 0, 4, 4), 128);
        assert_eq!(buf[..8], [[0, 0, 128, 128], [0, 0, 128, 128]].concat()[..]);
    }

    /// The architect's budget (2026-12-20): a real five-plane 88-px icon (Bilder, Standard)
    /// costs at most twice the same icon as a sprite (how it was drawn before the styles: its
    /// Standard look, composed here from the same planes). Timing, so run by hand:
    /// `cargo test --release -p nexus-scene-raster planes_vs_raster_88px -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing; run by hand in release"]
    fn planes_vs_raster_88px() {
        use nexus_app_icons::{art, icon_layers, AppIconArt, IconStyle};
        let Some(AppIconArt::Planes(icon)) = art("images", 88) else { panic!("images is Rams") };
        let (layers, len) =
            icon_layers(icon.roles, IconStyle::Default, Rgba8::new(20, 184, 166, 255));
        let planes = PlaneArt { w: 88, h: 88, coverage: icon.coverage, layers, len };
        let mut sprite = std::vec![0u8; 88 * 88 * 4];
        for (y, out) in sprite.as_chunks_mut::<{ 88 * 4 }>().0.iter_mut().enumerate() {
            let mut row = std::vec![0u8; 88 * 4];
            let mut canvas = RowCanvas::new(&mut row, y as i32, 88);
            paint_row(&mut canvas, &planes, (0, 0, 88, 88), 255);
            for (o, px) in out.as_chunks_mut::<4>().0.iter_mut().zip(row.as_chunks::<4>().0) {
                let a = u32::from(px[3]).max(1);
                let un = |c: u8| ((u32::from(c) * 255 + a / 2) / a).min(255) as u8;
                *o = [un(px[2]), un(px[1]), un(px[0]), px[3]];
            }
        }
        let rgba: &'static [u8] = std::vec::Vec::leak(sprite);
        let clear = Rgba8::new(0, 0, 0, 0);
        let mut planes_box = crate::tests::boxed(0, 0, 88, 88, 0, clear);
        planes_box.visual.shape =
            nexus_layout_types::ShapeKind::Planes(std::boxed::Box::new(planes));
        let mut raster_box = crate::tests::boxed(0, 0, 88, 88, 0, clear);
        raster_box.visual.shape = nexus_layout_types::ShapeKind::Raster { w: 88, h: 88, rgba };
        let time = |b: &nexus_layout::LayoutBox| {
            let mut row = vec![40u8; 88 * 4];
            let t = std::time::Instant::now();
            for _ in 0..400 {
                for y in 0..88 {
                    let mut canvas = RowCanvas::new(&mut row, y, 88);
                    crate::paint_box_row(&mut canvas, b);
                }
            }
            t.elapsed().as_secs_f64()
        };
        let (_, _) = (time(&planes_box), time(&raster_box));
        let (p, r) = (time(&planes_box), time(&raster_box));
        std::println!(
            "planes {:.3} ms, raster {:.3} ms per icon, ratio {:.2}",
            p * 2.5,
            r * 2.5,
            p / r
        );
        assert!(p / r <= 2.0, "planes {p} s vs raster {r} s");
    }
}
