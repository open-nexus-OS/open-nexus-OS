// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What of an app's buffer a layer samples (ADR-0119): the layer's own size, one to one.
//! An app's picture is never drawn at another size than its own; a window whose frame is ahead of
//! its app shows windowd's own patch around it (`source` 0). The one exception is no picture: a
//! patch of the app's store, one colour, spread over a hover wash or a scrim (RFC-0109). The
//! frame's check and every executor ask here.
//! OWNERS: @gpu @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests below incl. `test_reject_a_stretched_surface`
//! ADR: docs/adr/0119-a-window-is-resized-by-a-conversation-the-frame-follows-the-pointer-the-app-answers-the-latest-size.md

use nexus_display_proto::surface_layers::PATCH_SIDE;

/// The size an app buffer's layer of `size` samples, for the content size its command names
/// (`(0, 0)`: the layer's); `one_colour`: declared `LAYER_SOLID`. `None`: a picture at another
/// size than its own — the frame that holds such a layer is refused.
pub(crate) fn app_sample(
    size: (u32, u32),
    content: (u32, u32),
    one_colour: bool,
) -> Option<(u32, u32)> {
    if content == (0, 0) || content == size {
        return Some(size);
    }
    let patch = 1..=u32::from(PATCH_SIDE);
    (one_colour && patch.contains(&content.0) && patch.contains(&content.1)).then_some(content)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{layer, request};
    use super::super::{Geometry, Surfaces};
    use super::*;
    use nexus_gfx::command::buffer::{Command, LAYER_SOLID};

    /// `source`'s layer of `size` with `content` and `extra` flags.
    fn sized(source: u32, size: (u32, u32), content: (u32, u32), extra: u32) -> Command {
        let mut c = layer(source, 0, (0, 0, size.0, size.1));
        if let Command::CompositeLayer { content_w, content_h, flags, .. } = &mut c {
            (*content_w, *content_h) = content;
            *flags |= extra;
        }
        c
    }

    #[test]
    fn test_reject_a_stretched_surface() {
        let g = Geometry::for_request(&request(640, 480));
        let mut t = Surfaces::new();
        let a = t.insert(1, 10, g).expect("a");
        let admits = |c: Command| t.admits_commands(&[c]);
        assert!(admits(sized(a, (640, 480), (0, 0), 0)), "one to one");
        assert!(admits(sized(a, (640, 480), (640, 480), 0)), "its own size, said");
        assert!(!admits(sized(a, (800, 600), (640, 480), 0)), "spread over a larger frame");
        assert!(!admits(sized(a, (320, 240), (640, 480), 0)), "squeezed into a smaller one");
        assert!(!admits(sized(a, (640, 480), (640, 479), 0)), "one row off");
        assert!(!admits(sized(a, (640, 480), (0, 480), 0)), "half a content size");
        assert!(!admits(sized(a, (640, 480), (320, 240), LAYER_SOLID)), "a picture called solid");
        // One refused layer refuses the frame.
        let good = sized(a, (640, 480), (0, 0), 0);
        assert!(!t.admits_commands(&[good, sized(a, (800, 600), (640, 480), 0)]));
    }

    /// The patches keep spreading: windowd's own (the layout, source 0) and the app's declared
    /// ones — a wash, a scrim (RFC-0109: the 14×14 inside of a patch).
    #[test]
    fn a_patch_of_one_colour_is_spread() {
        let g = Geometry::for_request(&request(640, 480));
        let mut t = Surfaces::new();
        let a = t.insert(1, 10, g).expect("a");
        assert!(t.admits_commands(&[
            sized(0, (800, 600), (14, 14), LAYER_SOLID),
            sized(a, (300, 40), (14, 14), LAYER_SOLID),
            sized(a, (8, 200), (14, 14), LAYER_SOLID),
        ]));
        assert!(!t.admits_commands(&[sized(a, (300, 40), (14, 14), 0)]), "not declared one colour");
        assert_eq!(app_sample((300, 40), (14, 14), true), Some((14, 14)));
        assert_eq!(app_sample((300, 40), (0, 0), true), Some((300, 40)));
    }
}
