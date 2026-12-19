// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: One app-declared material-glass REGION composited through the
//! `nexus-gfx` layer SSOT (RFC-0067 Revival R1) — the per-region seam split
//! out of `shell_window.rs` (module-size ratchet): whole-window glass stays
//! there, the region recipe lives here. Re-exported through `shell_window`
//! so the scene encoder's call sites read unchanged.
//! A region's material decides two things apart (`motion_geometry::region_compose`, host-tested):
//! whether it is an occluder (`opaque`) and whether it has a backdrop — the plain material
//! (reduce transparency) is neither: its pixels' alpha over what lies below.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: driven by `runtime/scene.rs` encode paths + QEMU smoke.

use crate::compositor::{DARK_GLASS_SATURATION_PERCENT, RETAINED_ROW_OFFSET};
use nexus_gfx::{BackdropCache, Layer, LayerBackdrop, LayerShadow, RenderCommandEncoder};

/// Parameters for one **material-tagged glass region** of a client surface (R1
/// layer seam). Unlike [`GlassCompositeParams`] (a whole window), this composites
/// an arbitrary sub-rect the app declared as glass, sampling its content from the
/// app's buffer (RFC-0114) and blurring the retained backdrop behind it.
#[derive(Clone, Copy)]
pub(crate) struct MaterialLayerParams {
    pub src_row_abs: u32,
    pub src_x: u32,
    pub width: u32,
    pub height: u32,
    pub dst_x: u32,
    pub dst_y: u32,
    pub corner_radius: u32,
    pub shadow_alpha: u32,
    /// Backdrop blur radius (from the glass level: panel/card/subtle/window).
    pub blur_radius: u32,
    /// The window's transform id (`slot + 1`; `0` for the desktop's own regions): every slice of
    /// a window shares it — the transform override, and the damage's origin (TASK-0215 5c-3 P5:
    /// a glass blurs its backdrop again only for a change below it, never for its own content).
    pub layer_id: u32,
    /// An opaque region (TASK-0337: the content pane): the planner draws nothing below it
    /// inside its rounded rectangle (`LAYER_OPAQUE`).
    pub opaque: bool,
    /// Whether the region is composed over its blurred backdrop (glass). Not `!opaque`: the
    /// plain material has neither a backdrop nor a cover.
    pub backdrop: bool,
    /// The layer's identity across presents (RFC-0109: the planner's match).
    pub key: u32,
    /// What the region samples (RFC-0114 §6): the surface's buffer, the slot of its newest
    /// present and that present's seq (the content's generation).
    pub source: (u32, u8, u32),
}

/// Composite one app-declared glass region through the `nexus-gfx` layer SSOT —
/// the same recipe as [`ShellWindow::composite_glass`], per region, with the
/// backdrop re-blurred live each present (`BackdropCache::None`; a per-region
/// blur cache is a later optimization). This is how the shell's topbar/dock/cards
/// become real frosted layers over the wallpaper (RFC-0067 Revival R1).
pub(crate) fn composite_material_glass(
    encoder: &mut RenderCommandEncoder<'_>,
    p: MaterialLayerParams,
    mode_w: u32,
    mode_h: u32,
) {
    if p.width == 0 || p.height == 0 || p.dst_x >= mode_w || p.dst_y >= mode_h {
        return;
    }
    let w = p.width.min(mode_w.saturating_sub(p.dst_x));
    let h = p.height.min(mode_h.saturating_sub(p.dst_y));
    let _ = encoder.composite_layer_full(
        &Layer {
            src_row_abs: p.src_row_abs,
            src_x: p.src_x,
            width: w,
            height: h,
            content_w: 0,
            content_h: 0,
            dst_x: p.dst_x,
            dst_y: p.dst_y,
            opacity: 255,
            corner_radius: p.corner_radius,
            layer_id: p.layer_id,
            content_epoch: p.source.2,
            scroll_band_top_abs: 0,
            scroll_band_h: 0,
            source: p.source.0,
            slot: p.source.1,
            shadow: (p.shadow_alpha > 0).then_some(LayerShadow {
                blur: 24,
                offset_y: 8,
                alpha: p.shadow_alpha,
            }),
            backdrop: p.backdrop.then_some(LayerBackdrop {
                blur_radius: p.blur_radius,
                saturation_percent: DARK_GLASS_SATURATION_PERCENT,
                restore_halo_pad: 0,
                retained_src_y_offset: RETAINED_ROW_OFFSET,
                cache: BackdropCache::None,
            }),
            opaque: p.opaque,
            solid: false,
            key: p.key,
        },
        (mode_w, mode_h),
    );
}
