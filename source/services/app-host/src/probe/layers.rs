// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! app-host `DslApp` material regions — the region list of the surface's structure
//! (`OP_SURFACE_TREE`, RFC-0109; the R1 seam): split out of `interaction.rs` (module-size
//! ratchet) — the hit-testing stays there, the compositor-region seam lives here.

use super::*;

impl super::DslApp {
    /// The material-tagged regions of the current layout (the R1 seam, RFC-0116; the decision per
    /// box is `crate::region_kind`): a blur surface on the wallpaper (`panel`, `window`, `dock`, `thin`, `ultraThin`) becomes a glass
    /// `LayerDesc` of its backdrop's bucket — windowd composites it as a real frosted
    /// `nexus-gfx` layer — and an opaque surface (`pane`, `overlay`) an occluder; a `card` is
    /// painted into the surface and is no region; a `.lift(dock)` container on the desktop is a
    /// plain dock region (its pixels above the windows, no blur). They ride the
    /// surface's structure (`band::send_tree`), so a re-created surface declares them anew with
    /// its first present — and windowd clears them at create, so neither side can carry a stale
    /// set alone. A box of a band's content is no region: it moves with its layer, its tint is in
    /// the band. A box an animation moves declares its region where it is painted now (its
    /// translate and scale) — a blur never sits where the glass it frosts is not (the greeter's
    /// entry); a fade keeps it (the material is there, its tint fades). Returns the count
    /// written into `out`; `nodes[i]` is region `i`'s node (a motion layer claims the regions of
    /// its subtree, TASK-0354 P2).
    pub(super) fn regions(
        &self,
        out: &mut [wire::LayerDesc; wire::MAX_SURFACE_LAYERS],
        nodes: &mut [usize; wire::MAX_SURFACE_LAYERS],
    ) -> usize {
        let mut expanded =
            [nexus_scene_raster::NodeAnim::identity(0); super::anim::MAX_EXPANDED_ANIMS];
        let k = self.expand_node_anims(&mut expanded);
        let anims = &expanded[..k];
        // The region inside the base layer (windowd refuses a structure with one outside it).
        let (sw, sh) = (self.w as i32, self.h as i32);
        let fit = |b: &nexus_layout::LayoutBox| {
            let (x, y, w, h) = (b.rect.x.0, b.rect.y.0, b.rect.width.0, b.rect.height.0);
            let (x, y, w, h) =
                match nexus_scene_raster::covering_index(anims, b.node_id).map(|i| &anims[i]) {
                    Some(a) => a.transform_rect(x, y, w, h),
                    None => (x, y, w, h),
                };
            let (x0, y0) = (x.max(0), y.max(0));
            let (x1, y1) = ((x + w).min(sw), (y + h).min(sh));
            (x1 > x0 && y1 > y0).then(|| (x0 as u16, y0 as u16, (x1 - x0) as u16, (y1 - y0) as u16))
        };
        let layers = out;
        let mut n = 0;
        let mut dropped = 0usize;
        // Solid materials (TASK-0337, reduce transparency): the same regions at the same levels,
        // the glass ones plain — stacked alike, composed without a backdrop.
        let solid = wire::theme_is_solid(self.theme_mode);
        // Only the desktop's clear base lifts a bare container (`.lift(dock)`).
        let clear_base = self.page_base_alpha() == 0;
        for b in &self.layout.boxes {
            if self.in_band(b) {
                continue;
            }
            let kind = match b.visual.material {
                _ if b.lift => crate::region_kind::lift_region(b.glass_nested, clear_base),
                Some(material) => {
                    let full = b.visual.opacity.is_none_or(|o| o.0 >= 255);
                    crate::region_kind::region_kind(material, b.glass_nested, full, solid)
                }
                None => None,
            };
            let Some((material, glass_level)) = kind else { continue };
            if n >= wire::MAX_SURFACE_LAYERS {
                dropped += 1;
                continue;
            }
            let Some((x, y, w, h)) = fit(b) else { continue };
            layers[n] = wire::LayerDesc {
                x,
                y,
                w,
                h,
                material,
                glass_level,
                // A lift is its pixels alone: no corner, no shadow of its own.
                radius: if b.lift {
                    0
                } else {
                    b.visual.corner_radius.top_left.0.clamp(0, 255) as u8
                },
                shadow_alpha: if b.visual.shadow.is_some() && !b.lift { 80 } else { 0 },
            };
            nodes[n] = b.node_id;
            n += 1;
        }
        // On a change of the region count only: every full present (a keystroke's too)
        // re-declares the structure, and a line each time would put typing rhythm into the log
        // (the privacy rule).
        static LAST: core::sync::atomic::AtomicUsize =
            core::sync::atomic::AtomicUsize::new(usize::MAX);
        if LAST.swap(n, core::sync::atomic::Ordering::Relaxed) != n {
            raw_marker(&alloc::format!("apphost: submitted {n} layers"));
        }
        if dropped > 0 {
            // A silent `break` here once cost half a page its glass — the
            // cap is a wire constant, exceeding it must be visible.
            raw_marker(&alloc::format!("apphost: {dropped} glass regions over the layer cap"));
        }
        n
    }
}
