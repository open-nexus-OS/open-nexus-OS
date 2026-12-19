// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the region a box of the layout declares to windowd (RFC-0116, RFC-0109): which
//! material byte and glass level a material box — or a `.lift(dock)` container — is. Same
//! one-cfg shape as `file_filter`: `probe/layers.rs` writes the region list (OS-only); the
//! decision lives here, where host tests reach it.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `mod tests` below
//! ADR: docs/rfcs/RFC-0116-one-token-set-the-design-artifacts-roles-text-styles-grid-shapes-and-materials.md

use nexus_display_proto::client_surface as wire;

/// The region a material box declares (RFC-0116), if any: `(MATERIAL_*, GLASS_*)`.
///
/// A blur surface is a glass region of its backdrop's bucket — only as a ROOT: one blur per
/// stack, and a nested one blends into its parent's pixels. A floating overlay is frosted over
/// the regular blur (`GLASS_PANEL`'s bucket) as a root; nested (a floating action bar on a pane)
/// it cannot blur and is opaque. An opaque surface drawn at full opacity is an occluder wherever
/// it sits; faded, it shows what lies below and must not claim to hide it. A card is painted,
/// never a region.
///
/// Under the solid theme (`solid`, reduce transparency) the list is the same with
/// `MATERIAL_PLAIN` where glass is: the region keeps its level — windowd stacks it exactly like
/// the glass — and loses only its backdrop. Plain is no occluder, so a faded root keeps its
/// region like glass does; the opaque rows do not differ.
pub(crate) fn region_kind(
    material: nexus_layout_types::Material,
    nested: bool,
    full: bool,
    solid: bool,
) -> Option<(u8, u8)> {
    use nexus_layout_types::Material;
    let stacking = if solid { wire::MATERIAL_PLAIN } else { wire::MATERIAL_GLASS };
    let glass = |level| (!nested).then_some((stacking, level));
    match material {
        Material::Overlay if nested => full.then_some((wire::MATERIAL_OPAQUE, 0)),
        Material::Panel | Material::Overlay => glass(wire::GLASS_PANEL),
        Material::Window => glass(wire::GLASS_WINDOW),
        Material::Dock => glass(wire::GLASS_DOCK),
        Material::Thin => glass(wire::GLASS_THIN),
        Material::UltraThin => glass(wire::GLASS_ULTRA_THIN),
        Material::Pane => full.then_some((wire::MATERIAL_OPAQUE, 0)),
        Material::Card => None,
    }
}

/// The region a `.lift(dock)` container declares: the plain material at the dock's level — its
/// own pixels composed above the windows with the dock, no backdrop (design artifacts: the
/// tablet dock's bare nav row over the launcher's scrim). Only as a root (a lift nested in a
/// region rides that region's pixels) and only on a CLEAR base — the desktop's, where the pixels
/// under the container are its ink over transparency and nothing else; on any other surface
/// the base under it is the window's own and a lift declares nothing. The same in both themes.
pub(crate) fn lift_region(nested: bool, clear_base: bool) -> Option<(u8, u8)> {
    (!nested && clear_base).then_some((wire::MATERIAL_PLAIN, wire::GLASS_DOCK))
}

#[cfg(test)]
mod tests {
    use super::{lift_region, region_kind, wire};
    use nexus_layout_types::Material;

    const MATERIALS: [Material; 8] = [
        Material::Panel,
        Material::Window,
        Material::Dock,
        Material::Thin,
        Material::UltraThin,
        Material::Card,
        Material::Pane,
        Material::Overlay,
    ];

    const SHAPES: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

    /// Reduce transparency declares the translucent theme's regions with the glass swapped for
    /// the plain material — same boxes, same levels — and its opaque rows unchanged.
    #[test]
    fn the_solid_theme_declares_the_glass_regions_plain_at_the_same_levels() {
        let (mut plain, mut opaque) = (0, 0);
        for material in MATERIALS {
            for (nested, full) in SHAPES {
                let glass = region_kind(material, nested, full, false);
                let solid = region_kind(material, nested, full, true);
                let swapped = glass.map(|(m, level)| match m {
                    wire::MATERIAL_GLASS => (wire::MATERIAL_PLAIN, level),
                    m => (m, level),
                });
                assert_eq!(solid, swapped, "{material:?} nested={nested} full={full}");
                match solid {
                    Some((wire::MATERIAL_PLAIN, _)) => plain += 1,
                    Some((wire::MATERIAL_OPAQUE, 0)) => {
                        assert_eq!(glass, solid, "an opaque row is the same in both themes");
                        opaque += 1;
                    }
                    Some(other) => panic!("{material:?}: {other:?} under the solid theme"),
                    None => {}
                }
            }
        }
        assert!(plain > 0 && opaque > 0, "the table holds both kinds");
    }

    /// The solid theme never declares glass (a blur it promised not to draw), and the
    /// translucent theme never the plain material.
    #[test]
    fn test_reject_glass_under_the_solid_theme() {
        for material in MATERIALS {
            for (nested, full) in SHAPES {
                let kind = |solid| region_kind(material, nested, full, solid).map(|(m, _)| m);
                assert_ne!(kind(true), Some(wire::MATERIAL_GLASS), "{material:?}");
                assert_ne!(kind(false), Some(wire::MATERIAL_PLAIN), "{material:?}");
            }
        }
    }

    /// A faded root keeps its region under both themes (the material is there, its tint fades);
    /// an opaque surface is an occluder at full opacity only.
    #[test]
    fn a_faded_plain_root_keeps_its_region_and_a_faded_pane_none() {
        assert_eq!(
            region_kind(Material::Panel, false, false, true),
            Some((wire::MATERIAL_PLAIN, wire::GLASS_PANEL))
        );
        assert_eq!(
            region_kind(Material::Dock, false, false, true),
            Some((wire::MATERIAL_PLAIN, wire::GLASS_DOCK))
        );
        assert_eq!(region_kind(Material::Pane, false, false, true), None);
        assert_eq!(region_kind(Material::Overlay, true, false, true), None);
        assert_eq!(region_kind(Material::Card, false, true, true), None);
    }

    /// A lift on the desktop is the plain material at the dock's level — stacked with the dock,
    /// composed from its pixels, no blur.
    #[test]
    fn a_lift_on_the_desktop_is_a_plain_dock_region() {
        assert_eq!(lift_region(false, true), Some((wire::MATERIAL_PLAIN, wire::GLASS_DOCK)));
    }

    /// Only the desktop's clear base lifts: on a window's surface (its base is its own fill) a
    /// lift declares nothing, and a lift nested in a region rides that region.
    #[test]
    fn test_reject_lift_on_a_window_surface_declares_no_region() {
        assert_eq!(lift_region(false, false), None, "a window's base is not clear");
        assert_eq!(lift_region(true, true), None, "nested in a region");
        assert_eq!(lift_region(true, false), None);
    }
}
