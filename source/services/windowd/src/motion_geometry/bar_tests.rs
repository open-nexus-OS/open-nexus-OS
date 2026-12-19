// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host tests of `bar_in_a_lifted_region` (scene pass 2b): the desktop's top-bar strip
//! is composed a second time over the windows unless a region lifted above them, sampling the
//! base, covers it already — a page-sized sheet painted under the bar. A claimed sheet (its pixels
//! in the store, the bar not among them), a sheet below the windows, one that leaves a column or
//! a row of the strip, and the greeter's surface keep the strip.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use super::*;
use nexus_display_proto::client_surface::{
    LayerDesc, GLASS_DOCK, GLASS_THIN, MATERIAL_GLASS, MATERIAL_OPAQUE, MATERIAL_PLAIN,
};

const STRIP: (u32, u32) = (1920, 36);

fn sheet(material: u8, (w, h): (u16, u16)) -> LayerDesc {
    LayerDesc { x: 0, y: 0, w, h, material, glass_level: GLASS_DOCK, ..LayerDesc::default() }
}

fn tree_of(regions: &[LayerDesc]) -> SurfaceTree {
    let mut tree = SurfaceTree::EMPTY;
    for (slot, r) in tree.regions.iter_mut().zip(regions) {
        *slot = *r;
    }
    tree.region_count = regions.len();
    tree
}

/// The full launcher's sheet in the base (its layer found no room): a page-sized glass at the
/// dock's level, lifted with the dock — its pixels hold the bar, the strip is not drawn again. The
/// plain material in its place under reduce transparency stacks alike.
#[test]
fn a_lifted_page_sheet_in_the_base_carries_the_bar() {
    for material in [MATERIAL_GLASS, MATERIAL_PLAIN] {
        let tree = tree_of(&[sheet(material, (1920, 1080))]);
        assert!(bar_in_a_lifted_region(&tree, Lift::PanelsAndDock, STRIP));
    }
}

/// A motion layer's sheet samples the store, where the bar is not: the strip draws the bar over
/// it.
#[test]
fn test_reject_a_claimed_sheet_carrying_the_bar() {
    let mut tree = tree_of(&[sheet(MATERIAL_GLASS, (1920, 1080))]);
    tree.motions[0] = MotionLayerDesc {
        w: 1920,
        h: 1080,
        regions: 0b1,
        sx: 0,
        sy: 1080,
        ..MotionLayerDesc::EMPTY
    };
    tree.motion_count = 1;
    assert_eq!(region_owner(&tree, 0), Some(0));
    assert!(!bar_in_a_lifted_region(&tree, Lift::PanelsAndDock, STRIP));
}

/// A sheet the windows cover (a fullscreen window keeps the dock's level below it), the greeter's
/// surface, a window-level glass, an opaque region: none is drawn above the windows as glass, so
/// none carries the bar there.
#[test]
fn test_reject_a_sheet_below_the_windows_carrying_the_bar() {
    let tree = tree_of(&[sheet(MATERIAL_GLASS, (1920, 1080))]);
    assert!(!bar_in_a_lifted_region(&tree, Lift::Panels, STRIP), "fullscreen window");
    assert!(!bar_in_a_lifted_region(&tree, Lift::Nothing, STRIP), "the greeter");
    let thin = LayerDesc { glass_level: GLASS_THIN, ..sheet(MATERIAL_GLASS, (1920, 1080)) };
    assert!(!bar_in_a_lifted_region(&tree_of(&[thin]), Lift::PanelsAndDock, STRIP));
    let opaque = tree_of(&[sheet(MATERIAL_OPAQUE, (1920, 1080))]);
    assert!(!bar_in_a_lifted_region(&opaque, Lift::PanelsAndDock, STRIP));
}

/// A region that leaves part of the strip — a column at its end, its last row, its top-left
/// corner — does not hold the whole bar: the strip stays. So does an empty strip.
#[test]
fn test_reject_a_region_short_of_the_strip() {
    let short_w = tree_of(&[sheet(MATERIAL_GLASS, (1919, 1080))]);
    assert!(!bar_in_a_lifted_region(&short_w, Lift::PanelsAndDock, STRIP));
    let short_h = tree_of(&[sheet(MATERIAL_GLASS, (1920, 35))]);
    assert!(!bar_in_a_lifted_region(&short_h, Lift::PanelsAndDock, STRIP));
    let below = LayerDesc { y: 1, ..sheet(MATERIAL_GLASS, (1920, 1080)) };
    assert!(!bar_in_a_lifted_region(&tree_of(&[below]), Lift::PanelsAndDock, STRIP));
    let right = LayerDesc { x: 1, ..sheet(MATERIAL_GLASS, (1920, 1080)) };
    assert!(!bar_in_a_lifted_region(&tree_of(&[right]), Lift::PanelsAndDock, STRIP));
    let tree = tree_of(&[sheet(MATERIAL_GLASS, (1920, 1080))]);
    assert!(!bar_in_a_lifted_region(&tree, Lift::PanelsAndDock, (1920, 0)), "no strip");
    assert!(!bar_in_a_lifted_region(&tree_of(&[]), Lift::PanelsAndDock, STRIP), "no region");
}
