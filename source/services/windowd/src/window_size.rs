// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The app's window size applied by the window manager (RFC-0117): the window's
//! minimum (the app's and the WM's, never beyond the work area), the opening size of a freeform
//! window, and the clamp every resize, tile and restore goes through; and the room a dragged
//! window's buffer gets (ADR-0119). Pure, host-tested (`tests/window_size.rs`); the runtime calls
//! it from the intent reply, the create and the one frame-apply path.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/window_size.rs`
//!
//! The app's sizes arrive as `u16` from the wire and are untrusted: every result here is bounded
//! by the work area, so no app can make windowd size a window beyond the display.

use nexus_display_proto::layout::LAYOUT_MAX;
use nexus_display_proto::surface_alloc::size_class;
use nexus_display_proto::surface_layers::MAX_SURFACE_ROWS;

/// A size in px: `(width, height)`.
pub type Size = (u32, u32);

/// The buffer `(width, rows)` of a surface made while its window's edge is dragged (ADR-0119):
/// room for every size up to `reach`, the largest frame the drag can give, so that the later
/// steps need no new buffer. `create` is the surface's own `(width, height, rows)`. Its store
/// grows with the height; past [`MAX_SURFACE_ROWS`] a step makes a new surface. Never smaller
/// than the surface itself.
#[must_use]
pub fn drag_reserve(create: (u16, u16, u16), reach: Size) -> (u16, u16) {
    let (width, height, rows) =
        (u32::from(create.0), u32::from(create.1).max(1), u32::from(create.2));
    let store = rows.saturating_sub(height);
    let reach_rows = reach.1.saturating_add(store.saturating_mul(reach.1.div_ceil(height)));
    let px = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    (
        px(reach.0.min(LAYOUT_MAX.0).max(width)),
        px(reach_rows.min(u32::from(MAX_SURFACE_ROWS)).max(rows)),
    )
}

/// Whether a buffer `(width, rows)` is larger than its surface `(width, rows)` needs: larger than
/// the class a buffer of the surface's own size has.
#[must_use]
pub fn oversized(buffer: (u16, u16), surface: (u16, u16)) -> bool {
    let class = size_class(surface.0, surface.1);
    buffer.0 > class.0 || buffer.1 > class.1
}

/// The window's minimum content size: per axis the larger of the app's minimum (`0` = absent)
/// and the window manager's own, but never more than the work area.
#[must_use]
pub fn minimum(app_min: (u16, u16), wm_min: Size, work: Size) -> Size {
    (u32::from(app_min.0).max(wm_min.0).min(work.0), u32::from(app_min.1).max(wm_min.1).min(work.1))
}

/// The opening size of a freeform window: per axis the app's default (`0` = absent → the window
/// manager's default), clamped to `[minimum, work area]`.
#[must_use]
pub fn opening(app_default: (u16, u16), wm_default: Size, min: Size, work: Size) -> Size {
    let pick = |app: u16, wm: u32| if app == 0 { wm } else { u32::from(app) };
    clamp((pick(app_default.0, wm_default.0), pick(app_default.1, wm_default.1)), min, work)
}

/// A size the window manager applies (a resize, a tile zone, a restore): never below the
/// minimum, never beyond the work area. A tile zone smaller than the minimum gives the window
/// its minimum on that axis.
#[must_use]
pub fn clamp(size: Size, min: Size, work: Size) -> Size {
    // `min` is already bounded by the work area (`minimum`), so the order cannot invert.
    (size.0.max(min.0).min(work.0), size.1.max(min.1).min(work.1))
}
