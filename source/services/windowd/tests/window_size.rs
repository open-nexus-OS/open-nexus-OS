// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RFC-0117 — the app's window size under the window manager's rule, on the host:
//! the minimum (app ∨ WM, bounded by the work area), the opening size, and the clamp of every
//! resize, tile and restore. The wire path rides the QEMU lanes.
//! OWNERS: @ui

use nexus_display_proto::surface_alloc::size_class;
use windowd::window_size::{clamp, drag_reserve, minimum, opening, oversized};

const WM_MIN: (u32, u32) = (204, 120);
const WORK: (u32, u32) = (1280, 764);

#[test]
fn the_apps_minimum_wins_over_the_wms_when_larger() {
    assert_eq!(minimum((340, 600), WM_MIN, WORK), (340, 600));
    assert_eq!(minimum((100, 0), WM_MIN, WORK), (204, 120), "a smaller or absent one is the WM's");
}

/// ADR-0119: a dragged window's buffer holds every size the drag can reach, its store included.
#[test]
fn a_drag_reserves_the_room_of_every_size_it_can_reach() {
    // No store: the largest frame itself.
    assert_eq!(drag_reserve((640, 480, 480), WORK), (1280, 764));
    // A store of 480 rows beside a page of 480 grows with the height: two pages of it.
    assert_eq!(drag_reserve((640, 480, 960), WORK), (1280, 764 + 2 * 480));
    // Bounded by what a surface may have, and never smaller than the surface that asks.
    assert_eq!(drag_reserve((640, 100, 3000), WORK), (1280, 3072));
    assert_eq!(drag_reserve((1400, 900, 1000), WORK), (1400, 1000));
    assert_eq!(drag_reserve((640, 480, 480), (u32::MAX, u32::MAX)), (1920, 3072));
    assert_eq!(drag_reserve((640, 0, 0), WORK), (1280, 764), "no division by nothing");
}

#[test]
fn a_buffer_past_its_surfaces_class_is_oversized() {
    let class = size_class(700, 1000);
    assert!(!oversized(class, (700, 1000)), "its own class has no room to give back");
    assert!(oversized((class.0 + 1, class.1), (700, 1000)));
    assert!(oversized((class.0, class.1 + 1), (700, 1000)));
    assert!(!oversized((640, 480), (700, 1000)), "smaller is another matter");
}

#[test]
fn test_reject_a_minimum_beyond_the_display() {
    // An app cannot demand more than the work area: its minimum becomes the work area.
    assert_eq!(minimum((u16::MAX, u16::MAX), WM_MIN, WORK), WORK);
    assert_eq!(minimum((2000, 600), WM_MIN, WORK), (1280, 600));
}

#[test]
fn a_freeform_window_opens_at_the_apps_default_within_its_bounds() {
    let min = minimum((340, 600), WM_MIN, WORK);
    assert_eq!(opening((340, 600), (960, 636), min, WORK), (340, 600));
    // No default: the WM's, still never below the minimum.
    assert_eq!(opening((0, 0), (960, 636), min, WORK), (960, 636));
    assert_eq!(opening((0, 0), (300, 500), min, WORK), (340, 600));
    // A default beyond the display opens at the work area.
    assert_eq!(opening((4000, 4000), (960, 636), min, WORK), WORK);
}

#[test]
fn test_reject_a_resize_below_the_app_minimum() {
    let min = minimum((340, 600), WM_MIN, WORK);
    assert_eq!(
        clamp((204, 120), min, WORK),
        (340, 600),
        "a drag to the WM floor stops at the app's"
    );
    assert_eq!(clamp((800, 700), min, WORK), (800, 700), "growing is free");
    assert_eq!(clamp((5000, 5000), min, WORK), WORK, "but never past the work area");
    // A quarter tile smaller than the minimum gives the window its minimum on that axis.
    assert_eq!(clamp((640, 382), min, WORK), (640, 600));
}
