// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The mime-icon bake, shared by `build.rs` (which panics on an `Err`, naming the file) and the
// library's tests (synthetic assets). No inner docs: this file is `include!`d.
//
// File-type icons are plain sprites. The folder (`inode-directory.svg`, the design's folder,
// RFC-0056 amendment 2026-12-20) is two planes, `back` and `front`: painted once with the back's
// paint in red and the front's in green, the premultiplied channels are each plate's visible
// weight, so any folder colour is a linear sum without seams. It is fitted into its boxes by
// aspect (contain, centred — the renderer alone would stretch it) and its viewBox origin must be
// 0 (the renderer ignores an origin).

use nexus_paint_kernels::planes::{planes_pixel, PlaneLayer};
use nexus_svg::{map_paints, parse_svg, rasterize_document_at, Color, Paint, PaintView};

/// Supersampling factor for crisp anti-aliasing at small sizes.
pub const SS: u32 = 4;
/// The folder's boxes: Stash's grid tiles, the Settings "Ordnerfarbe" tile, Stash's rows.
pub const FOLDER_BOXES: &[(u32, u32)] = &[(48, 48), (44, 34), (28, 28)];
/// The self-check's bound per channel (Standard through the planes vs the direct render).
pub const FOLDER_SELF_CHECK_BOUND: u8 = 2;

/// The folder's design pair, `(back, front)` RGB — `nexus-theme-tokens`' Standard colour.
fn standard_pair() -> ([u8; 3], [u8; 3]) {
    match nexus_theme_tokens::FOLDER_COLORS[0].1 {
        Some((back, front)) => ([back.r, back.g, back.b], [front.r, front.g, front.b]),
        None => unreachable!("the Standard folder colour is a fixed pair"),
    }
}

/// The root viewBox's size; an origin other than 0 is refused.
fn view_box_size(svg: &str) -> Result<(f32, f32), String> {
    let raw = svg
        .split_once("viewBox=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(v, _)| v)
        .ok_or("the folder needs a viewBox")?;
    let v: Vec<f32> = raw.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    match v.as_slice() {
        [0.0, 0.0, w, h] if *w > 0.0 && *h > 0.0 => Ok((*w, *h)),
        _ => Err(format!("viewBox \"{raw}\" — the origin must be 0 0")),
    }
}

/// Renders a parsed folder fitted into `bw × bh` (contain, centred): premultiplied BGRA.
fn render_fitted(doc: &nexus_svg::SvgDocument, vw: f32, vh: f32, bw: u32, bh: u32) -> Result<Vec<u8>, String> {
    let (bws, bhs) = (bw * SS, bh * SS);
    let scale = (bws as f32 / vw).min(bhs as f32 / vh);
    let fw = ((vw * scale).round() as u32).clamp(1, bws);
    let fh = ((vh * scale).round() as u32).clamp(1, bhs);
    let art = rasterize_document_at(doc, fw, fh).map_err(|e| format!("render: {e:?}"))?;
    let (ox, oy) = ((bws - fw) / 2, (bhs - fh) / 2);
    let mut canvas = vec![0u8; (bws * bhs * 4) as usize];
    for y in 0..fh {
        let src = (y * fw * 4) as usize;
        let dst = (((y + oy) * bws + ox) * 4) as usize;
        canvas[dst..dst + (fw * 4) as usize].copy_from_slice(&art.buffer[src..src + (fw * 4) as usize]);
    }
    Ok(box_average_downscale(&canvas, bws, bhs, SS))
}

/// Validates the folder and bakes it at `bw × bh`: `[back, front]`, `bw × bh` bytes each.
pub fn bake_folder(svg: &str, bw: u32, bh: u32) -> Result<[Vec<u8>; 2], String> {
    let (vw, vh) = view_box_size(svg)?;
    let (back, front) = standard_pair();
    let mut doc = parse_svg(svg).map_err(|e| format!("parse: {e:?}"))?;
    let mut bad = false;
    let basis = |rgb: [u8; 3], c: Color| Paint::Color(Color { r: rgb[0], g: rgb[1], b: rgb[2], a: c.a });
    map_paints(&mut doc, &mut |_, view| match view {
        PaintView::Solid(c) if [c.r, c.g, c.b] == back => basis([255, 0, 0], c),
        PaintView::Solid(c) if [c.r, c.g, c.b] == front => basis([0, 255, 0], c),
        _ => {
            bad = true;
            Paint::None
        }
    });
    if bad {
        return Err("a folder paint outside the pair (back #7AF8D8, front #14B8A6; flat fills)".into());
    }
    let px = render_fitted(&doc, vw, vh, bw, bh)?;
    let channel = |k: usize| px.as_chunks::<4>().0.iter().map(|p| p[k]).collect::<Vec<u8>>();
    Ok([channel(2), channel(1)])
}

/// The Standard pair through the planes against the direct fitted render: the worst channel
/// difference, or an `Err` naming the first pixel past the bound.
pub fn self_check_folder(svg: &str, planes: &[Vec<u8>; 2], bw: u32, bh: u32) -> Result<u8, String> {
    let (vw, vh) = view_box_size(svg)?;
    let doc = parse_svg(svg).map_err(|e| format!("parse: {e:?}"))?;
    let direct = render_fitted(&doc, vw, vh, bw, bh)?;
    let (back, front) = standard_pair();
    let layers = [
        PlaneLayer { plane: 0, bgra: [back[2], back[1], back[0], 255], starts_group: true },
        PlaneLayer { plane: 1, bgra: [front[2], front[1], front[0], 255], starts_group: false },
    ];
    let mut worst = 0;
    for i in 0..(bw * bh) as usize {
        let got = planes_pixel(&[planes[0][i], planes[1][i]], &layers);
        let want = &direct[i * 4..i * 4 + 4];
        let d = (0..4).map(|k| got[k].abs_diff(want[k])).max().unwrap_or(0);
        if d > FOLDER_SELF_CHECK_BOUND {
            let (x, y) = (i as u32 % bw, i as u32 / bw);
            return Err(format!("self-check: pixel ({x}, {y}) differs by {d}"));
        }
        worst = worst.max(d);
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
