// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the desktop base's body under the windows (RFC-0121): one opaque layer per ink piece
//! (`body_ink`), the one full-screen piece for a base that declares none or a short share — and,
//! under a fullscreen window at rest, only the pieces' rows outside it (`body_ink::outside_rows`):
//! on the desktop the window ends above the taskbar, whose rows the base holds, while drawn under
//! the window too the base showed through the window's translucent glass. A base the windows
//! cover whole is left out before (`occlusion::cull`). Split out of `scene.rs` (the module-size
//! ratchet).
//! OWNERS: @ui @gpu
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the pieces and their cut on the host (`body_ink`); the scene by the QEMU lanes
//!   and the board

use super::AppSceneSnap;
use crate::client_surface::Shown;
use crate::frame_transform::FrameTransform;
use crate::layer_quota::LayerQuota;
use crate::window_scene::WindowId;
use nexus_gfx::Layer;

/// The rows `[top, bottom)` the fullscreen window covers across the display — `None` without one,
/// for one that does not span the display's width, and for one in motion (its transform moves it
/// off the frame it will hold: the base shows wherever the window is not yet).
pub(super) fn cover(
    fullscreen: Option<WindowId>,
    snaps: &[AppSceneSnap],
    transforms: &[(u32, FrameTransform)],
    width: u32,
) -> Option<(u32, u32)> {
    let Some(WindowId::App(slot)) = fullscreen else { return None };
    let sn = snaps.get(usize::from(slot))?;
    let p = sn.glass.as_ref()?;
    let moving = transforms.iter().any(|(k, t)| *k == sn.key && !t.is_identity());
    (!moving && p.x == 0 && p.w >= width).then(|| (p.y, p.y.saturating_add(p.h)))
}

/// Composes the desktop body of `size` from its shown slot `sh`: the pieces its ink (`desktop`)
/// declares within its share (`quota`), cut to the rows outside `cover`, each an opaque layer.
pub(super) fn encode_body(
    encoder: &mut nexus_gfx::RenderCommandEncoder<'_>,
    (sh, size): (Shown, (u32, u32)),
    (desktop, quota): (Option<&super::surface_layers_encode::LayerSnap>, &mut LayerQuota),
    cover: Option<(u32, u32)>,
    display: (u32, u32),
) {
    use super::surface_layers_encode::{key, DESKTOP_OWNER, KIND_BODY};
    let mut pieces = [(0, 0, 0, 0); nexus_display_proto::surface_layers::MAX_INK];
    let n = match desktop {
        Some(l) => super::quotas::body_pieces(l, quota, &mut pieces),
        None => crate::body_ink::pieces(None, size, &mut pieces),
    };
    let n = cover.map_or(n, |rows| crate::body_ink::outside_rows(&mut pieces, n, rows));
    for (i, &(x, y, pw, ph)) in pieces[..n].iter().enumerate() {
        let _ = encoder.composite_layer_full(
            &Layer {
                content_epoch: sh.generation,
                source: sh.buffer.source,
                slot: sh.slot,
                key: key(DESKTOP_OWNER, KIND_BODY, i as u32),
                ..Layer::opaque(y, x, pw, ph, x, y)
            },
            display,
        );
    }
}
