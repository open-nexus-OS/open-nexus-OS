// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The folder (`inode-directory`, the design's folder): two baked planes, `back` and `front`,
//! coloured at paint time in the system folder colour (`nexus-theme-tokens::FOLDER_COLORS`,
//! "Akzent" = the live accent with the back at half alpha). The ONE recolour path for Stash's
//! folders and the Settings "Ordnerfarbe" tiles (RFC-0056 amendment 2026-12-20).

use nexus_layout_types::{PlaneLayerSpec, Rgba8, MAX_PLANE_LAYERS};

use crate::baked;

/// The folder's planes: `back` is plane 0, `front` plane 1.
pub const FOLDER_PLANES: usize = 2;

/// The baked folder at one box: `w × h` bytes per plane, back then front.
#[derive(Debug, Clone, Copy)]
pub struct FolderArt {
    pub w: u32,
    pub h: u32,
    pub coverage: &'static [u8],
}

/// The folder baked for a `w × h` box: the exact box, else the smallest baked box that holds
/// it, else the largest (the painter samples nearest, so any box renders).
#[must_use]
pub fn folder_art(w: u32, h: u32) -> Option<FolderArt> {
    let boxes = baked::FOLDER_BOXES;
    let fits = boxes.iter().filter(|(bw, bh)| *bw >= w && *bh >= h).min_by_key(|(bw, bh)| bw * bh);
    let (bw, bh) = *fits.or_else(|| boxes.iter().max_by_key(|(bw, bh)| bw * bh))?;
    baked::folder_planes(bw, bh).map(|coverage| FolderArt { w: bw, h: bh, coverage })
}

/// The layers that colour the folder in `color` (a `FOLDER_COLORS` key; unknown = Standard)
/// under the live `accent`: back and front in one group.
#[must_use]
pub fn folder_look(color: &str, accent: Rgba8) -> ([PlaneLayerSpec; MAX_PLANE_LAYERS], u8) {
    let index = nexus_theme_tokens::folder_color_index(color).unwrap_or(0);
    let (back, front) =
        nexus_theme_tokens::folder_plates(nexus_theme_tokens::folder_color(index), accent);
    let mut out = [PlaneLayerSpec::EMPTY; MAX_PLANE_LAYERS];
    out[0] = PlaneLayerSpec { plane: 0, top: back, bottom: back, starts_group: true };
    out[1] = PlaneLayerSpec { plane: 1, top: front, bottom: front, starts_group: false };
    (out, FOLDER_PLANES as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod bake {
        include!("../build/bake.rs");
    }

    const FOLDER: &str = include_str!("../../../../resources/mimetypes/inode-directory.svg");

    #[test]
    fn the_folder_bakes_back_and_front_at_its_boxes() {
        for &(w, h) in baked::FOLDER_BOXES {
            let art = folder_art(w, h).expect("baked");
            assert_eq!((art.w, art.h), (w, h));
            assert_eq!(art.coverage.len(), FOLDER_PLANES * (w * h) as usize);
            let (back, front) = art.coverage.split_at((w * h) as usize);
            // The tab is back only; the body's middle is front only.
            let at = |p: &[u8], x: u32, y: u32| p[(y * w + x) as usize];
            let mid = h / 2 + h / 8;
            assert_eq!((at(back, w / 2, mid), at(front, w / 2, mid)), (0, 255), "{w}x{h} body");
        }
        assert_eq!(folder_art(28, 28).map(|a| a.w), Some(28));
        assert_eq!(folder_art(20, 20).map(|a| a.w), Some(28), "the smallest that holds it");
        assert_eq!(folder_art(40, 30).map(|a| (a.w, a.h)), Some((44, 34)));
        assert_eq!(folder_art(96, 96).map(|a| a.w), Some(48), "past the boxes the largest");
    }

    #[test]
    fn the_folder_bakes_undistorted_in_square_boxes() {
        for size in [28u32, 48] {
            let art = folder_art(size, size).expect("baked");
            let n = (size * size) as usize;
            let cover = |x: u32, y: u32| {
                let i = (y * size + x) as usize;
                (u32::from(art.coverage[i]) + u32::from(art.coverage[n + i])).min(255)
            };
            // The outline spans 860 × 660 of the 920 × 700 viewBox: its height through the tab
            // column, its width through the body's middle row, partial pixels by weight.
            let height = (0..size).map(|y| cover(size / 4, y)).sum::<u32>() as f32 / 255.0;
            let width = (0..size).map(|x| cover(x, size / 2)).sum::<u32>() as f32 / 255.0;
            let (want_h, want_w) = (size as f32 * 660.0 / 920.0, size as f32 * 860.0 / 920.0);
            assert!((height - want_h).abs() <= 1.0, "{size}: height {height} vs {want_h}");
            assert!((width - want_w).abs() <= 1.0, "{size}: width {width} vs {want_w}");
            let top = (0..size).find(|&y| cover(size / 4, y) > 0).unwrap_or(0);
            let bottom = (0..size).rev().find(|&y| cover(size / 4, y) > 0).unwrap_or(0);
            assert!(top.abs_diff(size - 1 - bottom) <= 1, "{size}: centred ({top}, {bottom})");
        }
    }

    #[test]
    fn folder_look_resolves_the_design_table_and_the_live_accent_at_half_back() {
        let accent = Rgba8::new(0x14, 0xB8, 0xA6, 255);
        for (key, pair) in nexus_theme_tokens::FOLDER_COLORS {
            let (layers, n) = folder_look(key, accent);
            assert_eq!(n, 2);
            let (back, front) = pair.unwrap_or((Rgba8::new(0x14, 0xB8, 0xA6, 127), accent));
            assert_eq!((layers[0].top, layers[1].top), (back, front), "{key}");
            assert!(layers[0].starts_group && !layers[1].starts_group);
        }
        let (violet, _) = folder_look("violet", accent);
        assert_eq!(violet[0].top, Rgba8::new(0xC4, 0xB0, 0xFD, 255));
        let (unknown, _) = folder_look("neon", accent);
        assert_eq!(unknown[1].top, Rgba8::new(0x14, 0xB8, 0xA6, 255), "unknown = Standard");
    }

    #[test]
    fn the_folder_asset_passes_its_self_check() {
        for &(w, h) in bake::FOLDER_BOXES {
            let planes = bake::bake_folder(FOLDER, w, h).expect("bakes");
            assert!(bake::self_check_folder(FOLDER, &planes, w, h).expect("passes") <= 2);
        }
    }

    #[test]
    fn test_reject_folder_paint_outside_the_pair() {
        let svg = FOLDER.replace("#14B8A6", "#FF0000");
        let e = bake::bake_folder(&svg, 48, 48).err().expect("refused");
        assert!(e.contains("outside the pair"), "{e}");
    }

    #[test]
    fn test_reject_folder_viewbox_origin() {
        let svg = FOLDER.replace("viewBox=\"0 0 920 700\"", "viewBox=\"60 200 920 700\"");
        let e = bake::bake_folder(&svg, 48, 48).err().expect("refused");
        assert!(e.contains("origin"), "{e}");
    }
}
