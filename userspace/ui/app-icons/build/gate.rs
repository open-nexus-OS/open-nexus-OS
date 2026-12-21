// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The app-icon asset gate and bake (RFC-0056 amendment 2026-12-20), shared by `build.rs` (which
// panics on an `Err`, naming the file) and the library's tests (synthetic assets). Needs `Role`
// and the Rams palette in scope (`src/rams.rs`). No inner docs: this file is `include!`d.
//
// An app ships three files: `icon.svg` (`0 0 1024 1024`), `icon.micro.svg` and
// `icon.symbolic.svg` (`0 0 24 24`). Master and micro carry `data-layer="symbol"`, and a Rams
// icon also `data-layer="background"` (the tile, plus a rim on the master); a free-standing icon
// has no background. A Rams icon bakes per-role planes: the tile and the rim as their own
// coverage, the symbol's ink / accent / ground as their visible weights in one render (each role
// in its own basis colour, so the premultiplied channels ARE the weights). The self-check lays
// the Standard look over those planes through the painter's own kernel and compares it with the
// renderer's direct output.

use std::path::{Path, PathBuf};

use nexus_paint_kernels::planes::{planes_pixel, PlaneLayer};
use nexus_svg::{
    layer_tags, map_paints, parse_svg, rasterize_document_at, retain_layer, Color, Paint,
    PaintSlot, PaintView,
};

/// Supersampling factor: rendered at 4×, box-averaged down.
pub const SS: u32 = 4;
/// The self-check's bound per channel (Standard through the planes vs the direct render).
pub const SELF_CHECK_BOUND: u8 = 2;
/// The bound on the tile's anti-aliased edge: there the tile and the rim each cover part of a
/// pixel, and the renderer composites them per subpixel while the planes keep one weight per
/// pixel — the rim over the tile differs by its alpha × (E[t·r] − E[t]·E[r]) ≤ alpha / 4 (under
/// 8 levels at .12). An exact edge would need a third background plane for the joint coverage.
pub const EDGE_BOUND: u8 = SELF_CHECK_BOUND + RIM_ALPHA.div_ceil(4);

/// One baked art at one size.
pub enum BakedArt {
    /// Free-standing art: straight RGBA, `w × h × 4`.
    Rgba(Vec<u8>),
    /// Rams art: one `w × h` plane per role, in `roles` order.
    Planes { roles: Vec<Role>, planes: Vec<Vec<u8>> },
}

/// The three files beside the manifest's `icon_svg` (`assets/icon.svg` → `icon.micro.svg`,
/// `icon.symbolic.svg`), each present.
pub fn variant_paths(master: &Path) -> Result<[PathBuf; 3], String> {
    let stem = master.with_extension("");
    let micro = stem.with_extension("micro.svg");
    let symbolic = stem.with_extension("symbolic.svg");
    for path in [master, micro.as_path(), symbolic.as_path()] {
        if !path.is_file() {
            return Err(format!("missing variant {} (every app ships all three)", path.display()));
        }
    }
    Ok([master.to_path_buf(), micro, symbolic])
}

/// The root `viewBox` must be exactly `want` (the renderer ignores a viewBox origin).
pub fn check_view_box(svg: &str, want: &str) -> Result<(), String> {
    let got = svg
        .split_once("viewBox=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(v, _)| v.split_whitespace().collect::<Vec<_>>().join(" "));
    match got {
        Some(v) if v == want => Ok(()),
        Some(v) => Err(format!("viewBox \"{v}\" — must be \"{want}\"")),
        None => Err(format!("no viewBox — must be \"{want}\"")),
    }
}

/// The symbolic file: 24 grid, no layers, monochrome through `currentColor` (no fixed colour).
/// Checked as an asset only: it is baked — and its render checked — with its first consumer, the
/// notification top bar.
pub fn check_symbolic(svg: &str) -> Result<(), String> {
    check_view_box(svg, "0 0 24 24")?;
    if svg.contains("data-layer") {
        return Err("a symbolic icon has no data-layer".into());
    }
    if !svg.contains("currentColor") {
        return Err("a symbolic icon paints with currentColor".into());
    }
    let fixed = ["fill=\"#", "stroke=\"#", "stop-color"].iter().any(|k| svg.contains(k));
    if fixed {
        return Err("a symbolic icon has no fixed colour (currentColor only)".into());
    }
    Ok(())
}

fn same_rgb(c: Color, rgb: [u8; 3]) -> bool {
    [c.r, c.g, c.b] == rgb
}

fn render(doc: &nexus_svg::SvgDocument, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let hi = rasterize_document_at(doc, w * SS, h * SS).map_err(|e| format!("render: {e:?}"))?;
    Ok(box_average_downscale(&hi.buffer, hi.width, hi.height, SS))
}

/// One channel (`0` blue … `3` alpha) of a premultiplied BGRA buffer.
fn channel(buf: &[u8], k: usize) -> Vec<u8> {
    buf.as_chunks::<4>().0.iter().map(|px| px[k]).collect()
}

fn opaque(rgb: [u8; 3], a: u8) -> Paint {
    Paint::Color(Color { r: rgb[0], g: rgb[1], b: rgb[2], a })
}

/// Validates one master or micro file and bakes it at `w × h`.
pub fn bake(svg: &str, w: u32, h: u32, micro: bool) -> Result<BakedArt, String> {
    check_view_box(svg, if micro { "0 0 24 24" } else { "0 0 1024 1024" })?;
    let doc = parse_svg(svg).map_err(|e| format!("parse: {e:?}"))?;
    let tags = layer_tags(&doc);
    if let Some(bad) = tags.iter().find(|t| **t != "background" && **t != "symbol") {
        return Err(format!("unknown data-layer \"{bad}\" (only background, symbol)"));
    }
    if tags.iter().filter(|t| **t == "symbol").count() != 1 {
        return Err("exactly one data-layer=\"symbol\" group is required".into());
    }
    if tags.iter().filter(|t| **t == "background").count() > 1 {
        return Err("at most one data-layer=\"background\" group".into());
    }
    if !tags.contains(&"background") {
        // Free-standing: the whole art, the same in every style.
        return Ok(BakedArt::Rgba(straight_rgba_from_premul_bgra(&render(&doc, w, h)?)));
    }
    let mut bad: Option<String> = None;
    // The tile: its gradient must be the Rams stops; rendered alone, opaque.
    let mut tile = doc.clone();
    retain_layer(&mut tile, "background");
    let mut rims = 0;
    map_paints(&mut tile, &mut |slot, view| match (slot, view) {
        (PaintSlot::Fill, PaintView::Gradient(stops))
            if stops.len() == 2
                && same_rgb(stops[0].color, TILE_TOP)
                && same_rgb(stops[1].color, TILE_BOTTOM) =>
        {
            opaque([255, 255, 255], 255)
        }
        (PaintSlot::Stroke, PaintView::Solid(c)) if same_rgb(c, INK) => {
            rims += 1;
            Paint::None
        }
        _ => {
            bad.get_or_insert_with(|| {
                "background is not the Rams tile (gradient #DCD8CE→#C9C4B8) and rim (ink stroke) \
                 — other families are not supported until their first app (doc §Families)"
                    .into()
            });
            Paint::None
        }
    });
    if let Some(e) = bad.take() {
        return Err(e);
    }
    match (micro, rims) {
        (false, 1) | (true, 0) => {}
        (false, n) => return Err(format!("the master's background needs one rim, has {n}")),
        (true, _) => return Err("the micro's background has no rim".into()),
    }
    let mut roles = vec![Role::Tile];
    let mut planes = vec![channel(&render(&tile, w, h)?, 3)];
    if !micro {
        let mut rim = doc.clone();
        retain_layer(&mut rim, "background");
        map_paints(&mut rim, &mut |slot, _| match slot {
            PaintSlot::Stroke => opaque([255, 255, 255], 255),
            PaintSlot::Fill => Paint::None,
        });
        roles.push(Role::Rim);
        planes.push(channel(&render(&rim, w, h)?, 3));
    }
    // The symbol: every paint is ink, accent or ground, each in its own basis colour with its
    // own alpha (the structural depth stays in the weights).
    let mut symbol = doc;
    retain_layer(&mut symbol, "symbol");
    let mut grounds = 0;
    map_paints(&mut symbol, &mut |_, view| match view {
        PaintView::Solid(c) if same_rgb(c, INK) => opaque([255, 0, 0], c.a),
        PaintView::Solid(c) if same_rgb(c, ACCENT) => opaque([0, 255, 0], c.a),
        PaintView::Solid(c) if same_rgb(c, GROUND) => {
            grounds += 1;
            opaque([0, 0, 255], c.a)
        }
        _ => {
            bad.get_or_insert_with(|| {
                "a Rams symbol paint outside the palette (ink #1C1B19, accent #0E7C7B, ground \
                 #DCD8CE; no gradients)"
                    .into()
            });
            Paint::None
        }
    });
    if let Some(e) = bad {
        return Err(e);
    }
    let sym = render(&symbol, w, h)?;
    roles.extend([Role::Ink, Role::Accent]);
    planes.extend([channel(&sym, 2), channel(&sym, 1)]);
    if grounds > 0 {
        roles.push(Role::Ground);
        planes.push(channel(&sym, 0));
    }
    Ok(BakedArt::Planes { roles, planes })
}

fn lerp_rgb(top: [u8; 3], bottom: [u8; 3], y: u32, h: u32) -> [u8; 3] {
    let t = (2 * y + 1) as f32 / (2 * h) as f32;
    core::array::from_fn(|k| {
        (f32::from(top[k]) + (f32::from(bottom[k]) - f32::from(top[k])) * t + 0.5) as u8
    })
}

/// The Standard look at row `y` of `h`, as the painter's layers: the tile, the rim over it, the
/// symbol's roles over both.
pub fn standard_layers(roles: &[Role], y: u32, h: u32) -> Vec<PlaneLayer> {
    let bgra = |rgb: [u8; 3], a: u8| [rgb[2], rgb[1], rgb[0], a];
    let mut out = Vec::new();
    let mut symbol_open = false;
    for (plane, role) in roles.iter().enumerate() {
        let plane = plane as u8;
        let (color, starts_group) = match role {
            Role::Tile => (bgra(lerp_rgb(TILE_TOP, TILE_BOTTOM, y, h), 255), true),
            Role::Rim => (bgra(INK, RIM_ALPHA), true),
            Role::Ink => (bgra(INK, 255), !symbol_open),
            Role::Accent => (bgra(ACCENT, 255), !symbol_open),
            Role::Ground => (bgra(GROUND, 255), !symbol_open),
        };
        symbol_open |= matches!(role, Role::Ink | Role::Accent | Role::Ground);
        out.push(PlaneLayer { plane, bgra: color, starts_group });
    }
    out
}

/// The Standard look through the planes against the direct render: the worst channel
/// difference inside the tile, or an `Err` naming the first pixel past `SELF_CHECK_BOUND`
/// (`EDGE_BOUND` where the tile's own coverage is partial).
pub fn self_check(svg: &str, art: &BakedArt, w: u32, h: u32) -> Result<u8, String> {
    let BakedArt::Planes { roles, planes } = art else {
        return Ok(0);
    };
    let doc = parse_svg(svg).map_err(|e| format!("parse: {e:?}"))?;
    let direct = render(&doc, w, h)?;
    let mut worst = 0;
    for y in 0..h {
        let layers = standard_layers(roles, y, h);
        for x in 0..w {
            let i = (y * w + x) as usize;
            let weights: Vec<u8> = planes.iter().map(|p| p[i]).collect();
            let got = planes_pixel(&weights, &layers);
            let want = &direct[i * 4..i * 4 + 4];
            let d = (0..4).map(|k| got[k].abs_diff(want[k])).max().unwrap_or(0);
            let edge = roles.first() == Some(&Role::Tile) && !matches!(planes[0][i], 0 | 255);
            if d > if edge { EDGE_BOUND } else { SELF_CHECK_BOUND } {
                return Err(format!(
                    "self-check: pixel ({x}, {y}) differs by {d} (planes {got:?}, direct {want:?})"
                ));
            }
            if !edge {
                worst = worst.max(d);
            }
        }
    }
    Ok(worst)
}

/// Box-average `factor`× downscale (premultiplied BGRA) — the windowd bake's downscaler.
pub fn box_average_downscale(src: &[u8], sw: u32, sh: u32, factor: u32) -> Vec<u8> {
    let (dw, dh, n) = (sw / factor, sh / factor, factor * factor);
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        for x in 0..dw {
            let mut acc = [0u32; 4];
            for sy in 0..factor {
                for sx in 0..factor {
                    let i = (((y * factor + sy) * sw + (x * factor + sx)) * 4) as usize;
                    for (c, a) in acc.iter_mut().enumerate() {
                        *a += u32::from(src[i + c]);
                    }
                }
            }
            let o = ((y * dw + x) * 4) as usize;
            for (c, a) in acc.iter().enumerate() {
                out[o + c] = (a / n) as u8;
            }
        }
    }
    out
}

/// Premultiplied BGRA → straight-alpha RGBA (the sprite blit's order).
pub fn straight_rgba_from_premul_bgra(src: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    for (px, o) in src.as_chunks::<4>().0.iter().zip(out.as_chunks_mut::<4>().0.iter_mut()) {
        let a = u32::from(px[3]);
        let un = |c: u8| match a {
            0 => 0,
            255.. => c,
            _ => ((u32::from(c) * 255 + a / 2) / a).min(255) as u8,
        };
        o.copy_from_slice(&[un(px[2]), un(px[1]), un(px[0]), px[3]]);
    }
    out
}
