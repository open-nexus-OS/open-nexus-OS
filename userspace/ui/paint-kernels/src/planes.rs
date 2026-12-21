// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! One pixel of a plane-coloured icon (`ShapeKind::Planes`, the app-icon styles): the art is
//! baked as per-role **visible weights** — for each role, how much of the pixel it shows in the
//! design's own compositing — and the style colours the roles at paint time. Layers of one group
//! add (their weights are disjoint); each group lays over the groups before it; the result lays
//! over the canvas with ONE source-over. The bake's self-check runs this same function against
//! the renderer's direct output, so the painter and the check cannot drift apart.

/// The most layers one art is coloured with (tile, rim, overlay, ink, accent, ground).
pub const MAX_LAYERS: usize = 6;

/// One coloured layer at the current row: which plane carries its weights, its straight colour
/// (blue, green, red, alpha — a gradient already resolved for the row), and whether it opens a
/// new group (the first layer always does).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneLayer {
    pub plane: u8,
    pub bgra: [u8; 4],
    pub starts_group: bool,
}

/// The premultiplied colour (blue, green, red, alpha) the layers make of one pixel's `weights`
/// (one per plane; a missing plane weighs 0), before any canvas.
#[must_use]
pub fn planes_pixel(weights: &[u8], layers: &[PlaneLayer]) -> [u8; 4] {
    let mut res = [0u32; 4];
    let mut group = [0u32; 4];
    let mut open = false;
    let close = |res: &mut [u32; 4], g: &[u32; 4]| {
        // The group, premultiplied at the 255·255 scale → 0..255, over the result so far.
        let ga = ((g[3] + 127) / 255).min(255);
        for k in 0..3 {
            let gc = ((g[k] + 32_512) / 65_025).min(ga);
            res[k] = gc + (res[k] * (255 - ga) + 127) / 255;
        }
        res[3] = ga + (res[3] * (255 - ga) + 127) / 255;
    };
    for layer in layers.iter().take(MAX_LAYERS) {
        if layer.starts_group && open {
            close(&mut res, &group);
            group = [0; 4];
        }
        open = true;
        let w = u32::from(weights.get(usize::from(layer.plane)).copied().unwrap_or(0));
        let wa = w * u32::from(layer.bgra[3]);
        for k in 0..3 {
            group[k] += wa * u32::from(layer.bgra[k]);
        }
        group[3] += wa;
    }
    if open {
        close(&mut res, &group);
    }
    [res[0] as u8, res[1] as u8, res[2] as u8, res[3] as u8]
}

/// Lays the pixel the layers make of `weights` over `dst` (premultiplied BGRA, one whole pixel),
/// at the node's `opacity` — one source-over, the painter's only canvas write for it.
pub fn planes_over(dst: &mut [u8], weights: &[u8], layers: &[PlaneLayer], opacity: u8) {
    lay_premul(dst, faded(planes_pixel(weights, layers), opacity));
}

/// A premultiplied pixel at `opacity`.
#[must_use]
pub fn faded(mut src: [u8; 4], opacity: u8) -> [u8; 4] {
    if opacity != 255 {
        for c in &mut src {
            *c = ((u32::from(*c) * u32::from(opacity) + 127) / 255) as u8;
        }
    }
    src
}

/// One source-over of a premultiplied pixel onto `dst` (the first whole pixel; shorter = no-op).
pub fn lay_premul(dst: &mut [u8], src: [u8; 4]) {
    let Some(dst) = dst.first_chunk_mut::<4>() else {
        return;
    };
    match src[3] {
        0 => return,
        255 => return *dst = src,
        _ => {}
    }
    let inv = 255 - u32::from(src[3]);
    for (d, s) in dst.iter_mut().zip(src) {
        *d = ((u32::from(*d) * inv + u32::from(s) * 255) / 255) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same compositing in floating point: groups of summed contributions, each over the
    /// result, then over the canvas.
    fn reference(dst: [u8; 4], weights: &[u8], layers: &[PlaneLayer], opacity: u8) -> [u8; 4] {
        let mut res = [0f32; 4];
        let mut group = [0f32; 4];
        let mut open = false;
        let close = |res: &mut [f32; 4], g: &[f32; 4]| {
            let ga = g[3].min(1.0);
            for k in 0..3 {
                res[k] = g[k].min(ga) + res[k] * (1.0 - ga);
            }
            res[3] = ga + res[3] * (1.0 - ga);
        };
        for l in layers {
            if l.starts_group && open {
                close(&mut res, &group);
                group = [0.0; 4];
            }
            open = true;
            let w = f32::from(weights.get(usize::from(l.plane)).copied().unwrap_or(0)) / 255.0;
            let a = w * f32::from(l.bgra[3]) / 255.0;
            for k in 0..3 {
                group[k] += a * f32::from(l.bgra[k]) / 255.0;
            }
            group[3] += a;
        }
        if open {
            close(&mut res, &group);
        }
        let op = f32::from(opacity) / 255.0;
        let src: [f32; 4] = core::array::from_fn(|k| res[k] * op);
        core::array::from_fn(|k| {
            let d = f32::from(dst[k]) / 255.0;
            ((src[k] + d * (1.0 - src[3])) * 255.0).round() as u8
        })
    }

    fn layer(plane: u8, bgra: [u8; 4], starts_group: bool) -> PlaneLayer {
        PlaneLayer { plane, bgra, starts_group }
    }

    /// A tile, a rim over it at .12 and a symbol of two disjoint roles over both — over many
    /// weights, canvases and opacities, within 2 of the floating-point reference.
    #[test]
    fn planes_over_matches_the_f32_reference() {
        let layers = [
            layer(0, [0xCE, 0xD8, 0xDC, 255], true),
            layer(1, [0x19, 0x1B, 0x1C, 31], true),
            layer(2, [0x19, 0x1B, 0x1C, 255], true),
            layer(3, [0x7B, 0x7C, 0x0E, 255], false),
        ];
        let mut worst = 0;
        for tile in (0..=255).step_by(17) {
            for rim in (0..=255).step_by(51) {
                for ink in (0..=255u16).step_by(15) {
                    let accent = (255 - ink).min(200) as u8;
                    let weights = [tile as u8, rim as u8, ink as u8, accent];
                    for dst in [[0u8, 0, 0, 0], [40, 80, 120, 255], [10, 10, 10, 128]] {
                        for opacity in [255u8, 180, 64] {
                            let mut got = dst;
                            planes_over(&mut got, &weights, &layers, opacity);
                            let want = reference(dst, &weights, &layers, opacity);
                            for k in 0..4 {
                                worst = worst.max(got[k].abs_diff(want[k]));
                            }
                        }
                    }
                }
            }
        }
        assert!(worst <= 2, "worst channel difference {worst}");
    }

    /// No weight, no write; a missing plane weighs nothing; more than `MAX_LAYERS` are ignored.
    #[test]
    fn empty_weights_leave_the_canvas_and_short_data_is_safe() {
        let layers = [layer(0, [255, 255, 255, 255], true), layer(9, [0, 0, 255, 255], true)];
        let mut px = [1u8, 2, 3, 4];
        planes_over(&mut px, &[0], &layers, 255);
        assert_eq!(px, [1, 2, 3, 4]);
        planes_over(&mut px[..3], &[255], &layers, 255);
        assert_eq!(px, [1, 2, 3, 4], "a partial pixel is never written");
        assert_eq!(planes_pixel(&[255], &layers), [255, 255, 255, 255]);
    }
}
