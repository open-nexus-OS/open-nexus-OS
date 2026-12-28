// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What a frame draws of a window whose frame is ahead of its app (ADR-0119): the app's
//! last picture one to one at the frame's top left, cut where the frame is smaller; where the
//! frame is larger, the window's own colour in the window's own shape — the UNDERLAY, a solid
//! patch under the picture (`compositor/runtime/solid_surface.rs`). Nothing is stretched. Pure:
//! the scene draws what this decides.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `resize_frame_tests.rs`
//! ADR: docs/adr/0119-a-window-is-resized-by-a-conversation-the-frame-follows-the-pointer-the-app-answers-the-latest-size.md

use crate::window_size::Size;

/// Whether a window stands on its underlay: while its edge is dragged, and while its frame and
/// its app's picture (`base`, `None`: no picture yet) differ. A glass window is solid that long:
/// one change at the drag's begin and one at its end, none between a matched and a late frame.
/// This is the one place that decides it.
#[must_use]
pub fn stands_on_underlay(dragged: bool, frame: Size, base: Option<Size>) -> bool {
    dragged || base.is_some_and(|b| b != frame)
}

/// The window's parts in a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drawn {
    /// The picture's size on the screen.
    pub body: Size,
    /// The picture's own size where it differs from `body`: never (`(0, 0)`: one to one).
    pub content: Size,
    /// The underlay's size, when the window stands on one: its frame.
    pub underlay: Option<Size>,
}

/// What a frame draws of a window of `frame` whose app's picture is `base`.
#[must_use]
pub fn drawn(frame: Size, base: Size, on_underlay: bool) -> Drawn {
    Drawn {
        body: (frame.0.min(base.0), frame.1.min(base.1)),
        content: (0, 0),
        underlay: on_underlay.then_some(frame),
    }
}

impl Drawn {
    /// Where the layers the app declared end on the screen `display`, for a picture drawn at
    /// `origin`: with the picture. An app that is late declared them for a larger window, and
    /// none of them shows outside the frame.
    #[must_use]
    pub fn layers_end(&self, origin: (u32, u32), display: Size) -> Size {
        (
            origin.0.saturating_add(self.body.0).min(display.0),
            origin.1.saturating_add(self.body.1).min(display.1),
        )
    }
}

#[cfg(test)]
#[path = "resize_frame_tests.rs"]
mod tests;
