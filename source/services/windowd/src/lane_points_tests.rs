// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The lanes pull a window by its right edge (TASK-0145B P2, ADR-0119): the points the
//! injector presses (`proof-manifest/scenarios/targets.toml`) lie on that edge where windowd puts
//! the window, and the place it is pulled to is another size class.
//! OWNERS: @ui

use crate::surface_presentation::cascade_origin;
use nexus_widget_window::{Frame, ResizeEdge};

const TARGETS: &str =
    include_str!("../../../apps/selftest-client/proof-manifest/scenarios/targets.toml");

/// The lanes' display above the taskbar, and the bar over it.
const AREA: (u32, u32) = (1280, 744);
const BAR: i32 = 36;
/// Settings on it.
const WINDOW: (u32, u32) = (960, 620);
/// Under this width a page is compact (`docs/dev/dsl/syntax.md`, `device.sizeClass`).
const COMPACT: u32 = 640;

fn point(name: &str) -> (i32, i32) {
    let line = TARGETS.lines().find_map(|l| l.strip_prefix(name)?.trim().strip_prefix('='));
    let numbers = line.expect(name).trim().trim_matches(['[', ']']).split(',');
    let numbers: Vec<i32> = numbers.map(|n| n.trim().parse().expect(name)).collect();
    (numbers[0], numbers[1])
}

#[test]
fn the_injector_pulls_a_right_edge_across_a_size_class() {
    for (window, edge) in [(0, "settings_edge"), (39, "fortieth_edge")] {
        let (x, y) = cascade_origin(window, WINDOW, AREA, BAR);
        let frame = Frame { x, y, w: WINDOW.0, h: WINDOW.1, title_h: 0, close_w: 0 };
        let (from, to) = (point(edge), point(&format!("{edge}_narrow")));
        assert_eq!(frame.resize_edge_at(from.0, from.1), Some(ResizeEdge::Right), "{edge}");
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let pulled = Frame::resized(frame, ResizeEdge::Right, dx, dy, 1, 1, AREA.0, AREA.1, BAR);
        assert!(pulled.w < COMPACT, "{edge}: {} px", pulled.w);
        // And back: the narrow window's edge is under the point the pointer let go at.
        assert_eq!(pulled.resize_edge_at(to.0, to.1), Some(ResizeEdge::Right), "{edge}");
    }
}
