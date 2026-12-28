// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host tests of what a frame draws of a window whose frame is ahead of its app
//! (`resize_frame.rs`).

use super::*;

#[test]
fn a_resizing_window_draws_its_base_one_to_one() {
    let base = (640, 480);
    for frame in [(800, 600), (640, 480), (500, 300), (800, 300), (500, 600)] {
        let d = drawn(frame, base, true);
        assert_eq!(d.content, (0, 0), "never another size than the picture's own");
        assert_eq!(d.body, (frame.0.min(base.0), frame.1.min(base.1)));
        assert_eq!(d.underlay, Some(frame), "the window's colour fills its frame");
    }
    // Without a patch (no room in the atlas) the picture still is not spread.
    let d = drawn((800, 600), base, false);
    assert_eq!((d.body, d.content, d.underlay), (base, (0, 0), None));
}

#[test]
fn a_window_stands_on_its_underlay_only_while_frame_and_picture_differ_or_it_is_dragged() {
    let base = Some((640, 480));
    assert!(!stands_on_underlay(false, (640, 480), base), "at rest: no extra layer");
    assert!(stands_on_underlay(true, (640, 480), base), "one change at the drag's begin");
    assert!(stands_on_underlay(true, (800, 600), base));
    assert!(stands_on_underlay(false, (800, 600), base), "released, the app is late");
    assert!(!stands_on_underlay(false, (800, 600), None), "no picture: no window body");
}

#[test]
fn the_layers_of_a_late_app_end_with_its_picture() {
    let display = (1280, 800);
    // A frame smaller than the picture: a sidebar declared for the larger page is cut with it.
    let d = drawn((500, 300), (640, 480), true);
    assert_eq!(d.layers_end((100, 50), display), (600, 350));
    // Never past the display.
    assert_eq!(d.layers_end((1000, 700), display), display);
    assert_eq!(d.layers_end((u32::MAX, 0), display).0, 1280);
}
