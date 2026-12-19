// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a region's material byte (`LayerDesc::material`, app input) means to the
//! compositor beside where it stacks (`super::above_the_windows`): its backdrop blur and how its
//! layer composes. Glass is drawn over its blurred backdrop; the plain material (reduce
//! transparency) is drawn in the glass's place from its pixels' alpha — no backdrop, no cover;
//! an opaque region covers what lies below it; a byte no build knows is none of them. Read only
//! through `LayerDesc`'s predicates, so "no backdrop" is never derived from "is an occluder".
//! Pure, host-TESTED — the encoder (`compositor::runtime::surface_layers_encode`, OS-only) takes
//! both answers from here.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (with the stacking table of `above_the_windows`)
//! INVARIANTS: only glass has a backdrop and a blur radius; only an opaque region is an
//!   occluder; GLASS → PLAIN changes the backdrop alone.

use nexus_display_proto::client_surface::{LayerDesc, GLASS_DOCK, GLASS_THIN, GLASS_ULTRA_THIN};

/// The backdrop blur of a region's glass level (RFC-0116: the level is the bucket of a backdrop —
/// `regular` for a panel or a window, `thin`, `ultraThin`, `thick` for the dock), read from the
/// theme's backdrops so the compositor and the token set cannot disagree on a radius. Only glass
/// has a backdrop: none for an opaque region, the plain material or an unknown material byte.
pub(crate) fn region_blur(l: &LayerDesc) -> u32 {
    use nexus_theme_tokens::{BackdropToken, DarkTokens, Tokens};
    if !l.blurs() {
        return 0;
    }
    let backdrop = match l.glass_level {
        GLASS_THIN => BackdropToken::Thin,
        GLASS_ULTRA_THIN => BackdropToken::UltraThin,
        GLASS_DOCK => BackdropToken::Thick,
        // GLASS_PANEL, GLASS_WINDOW — and an unknown level takes the regular backdrop.
        _ => BackdropToken::Regular,
    };
    // The backdrops are theme-invariant (authored once in the base theme).
    u32::from(DarkTokens.backdrop(backdrop).blur)
}

/// How a region's layer composes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RegionCompose {
    /// An occluder: the planner draws nothing below it inside its rounded rectangle.
    pub(crate) opaque: bool,
    /// Drawn over its blurred backdrop.
    pub(crate) backdrop: bool,
}

/// How region `l`'s layer composes, by its material alone.
pub(crate) const fn region_compose(l: &LayerDesc) -> RegionCompose {
    RegionCompose { opaque: l.occludes(), backdrop: l.blurs() }
}

#[cfg(test)]
mod tests {
    use super::super::{above_the_windows, region_owner, Lift};
    use super::*;
    use nexus_display_proto::client_surface::{
        GLASS_PANEL, GLASS_WINDOW, MATERIAL_GLASS, MATERIAL_OPAQUE, MATERIAL_PLAIN,
    };
    use nexus_display_proto::surface_layers::{MotionLayerDesc, SurfaceTree};

    const LIFTS: [Lift; 3] = [Lift::Nothing, Lift::Panels, Lift::PanelsAndDock];
    const LEVELS: [u8; 6] =
        [GLASS_PANEL, GLASS_THIN, GLASS_ULTRA_THIN, GLASS_WINDOW, GLASS_DOCK, 0xff];

    fn of(material: u8, glass_level: u8) -> LayerDesc {
        LayerDesc { material, glass_level, ..LayerDesc::default() }
    }

    /// A tree whose one motion layer claims region 0 (region 1 is claimed by none).
    fn claiming_region_0() -> SurfaceTree {
        let mut tree = SurfaceTree::EMPTY;
        tree.motions[0] = MotionLayerDesc { regions: 0b1, ..MotionLayerDesc::EMPTY };
        tree.motion_count = 1;
        assert_eq!((region_owner(&tree, 0), region_owner(&tree, 1)), (Some(0), None));
        tree
    }

    /// Reduce transparency changes no stacking: at every level byte, under every lift, claimed
    /// by a motion layer or not, the plain material is where the glass is.
    #[test]
    fn plain_stacks_exactly_like_glass() {
        let tree = claiming_region_0();
        let mut lifted = 0;
        for level in 0..=u8::MAX {
            for lift in LIFTS {
                for i in [0, 1] {
                    let glass = above_the_windows(&tree, i, &of(MATERIAL_GLASS, level), lift);
                    let plain = above_the_windows(&tree, i, &of(MATERIAL_PLAIN, level), lift);
                    assert_eq!(plain, glass, "level {level} {lift:?} region {i}");
                    lifted += usize::from(plain);
                }
            }
        }
        assert!(lifted > 0, "the table holds lifted rows");
        assert!(above_the_windows(&tree, 1, &of(MATERIAL_PLAIN, GLASS_PANEL), Lift::Panels));
        assert!(above_the_windows(&tree, 1, &of(MATERIAL_PLAIN, GLASS_DOCK), Lift::PanelsAndDock));
        assert!(!above_the_windows(&tree, 1, &of(MATERIAL_PLAIN, GLASS_DOCK), Lift::Panels));
    }

    /// An opaque region carries level byte 0 — `GLASS_PANEL`'s value: it is the base's pixels
    /// (a window's pane), never a layer above the windows, claimed or not.
    #[test]
    fn test_reject_opaque_region_above_the_windows() {
        assert_eq!(GLASS_PANEL, 0, "an opaque region's level byte reads as the panel level");
        let tree = claiming_region_0();
        for lift in LIFTS {
            for i in [0, 1] {
                for level in 0..=u8::MAX {
                    let l = of(MATERIAL_OPAQUE, level);
                    assert!(!above_the_windows(&tree, i, &l, lift), "{lift:?} region {i}");
                }
            }
        }
    }

    /// The material byte is app input: a value no build knows lifts nothing, whatever level it
    /// names and whichever motion layer claims it.
    #[test]
    fn test_reject_unknown_material_above_the_windows() {
        let tree = claiming_region_0();
        for material in 3..=u8::MAX {
            for lift in LIFTS {
                for (i, level) in [(0, GLASS_PANEL), (1, GLASS_PANEL), (0, GLASS_DOCK)] {
                    let l = of(material, level);
                    assert!(!above_the_windows(&tree, i, &l, lift), "material {material}");
                }
            }
        }
    }

    /// The plain material takes its glass's place with no blur at any level — the trap: an
    /// early-out on "opaque" alone would hand it the regular backdrop.
    #[test]
    fn only_glass_blurs_its_backdrop() {
        for level in LEVELS {
            assert!(region_blur(&of(MATERIAL_GLASS, level)) > 0, "level {level}");
            assert_eq!(region_blur(&of(MATERIAL_PLAIN, level)), 0, "level {level}");
            assert_eq!(region_blur(&of(MATERIAL_OPAQUE, level)), 0, "level {level}");
        }
    }

    /// The plain layer is its pixels' alpha over what lies below: no backdrop and no cover (a
    /// faded root shows the desktop, never a hole); the opaque region stays the occluder.
    #[test]
    fn the_plain_material_has_no_backdrop_and_is_no_occluder() {
        for level in LEVELS {
            let plain = region_compose(&of(MATERIAL_PLAIN, level));
            assert_eq!(plain, RegionCompose { opaque: false, backdrop: false }, "level {level}");
            let glass = region_compose(&of(MATERIAL_GLASS, level));
            assert_eq!(glass, RegionCompose { opaque: false, backdrop: true }, "level {level}");
            let pane = region_compose(&of(MATERIAL_OPAQUE, level));
            assert_eq!(pane, RegionCompose { opaque: true, backdrop: false }, "level {level}");
        }
    }

    /// The material byte is app input: a value no build knows buys no blur pass and hides
    /// nothing below it.
    #[test]
    fn test_reject_unknown_material_as_glass_or_cover() {
        for material in 3..=u8::MAX {
            for level in LEVELS {
                let l = of(material, level);
                assert_eq!(region_blur(&l), 0, "material {material}");
                assert_eq!(region_compose(&l), RegionCompose { opaque: false, backdrop: false });
            }
        }
    }
}
