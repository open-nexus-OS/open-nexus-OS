// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the material byte of a surface region (`LayerDesc`, carried by `OP_SURFACE_TREE`) is
//! app input, read only through three predicates — the table over all 256 bytes: OPAQUE
//! occludes, GLASS stacks and blurs, PLAIN stacks without a backdrop, every other byte is inert.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_SCOPE: `LayerDesc::{blurs, stacks, occludes}`

use nexus_display_proto::client_surface::{
    LayerDesc, GLASS_DOCK, GLASS_PANEL, MATERIAL_GLASS, MATERIAL_OPAQUE, MATERIAL_PLAIN,
};

/// `(blurs, stacks, occludes)` of a region of material `material`.
fn answers(material: u8, glass_level: u8) -> (bool, bool, bool) {
    let l = LayerDesc { material, glass_level, ..LayerDesc::default() };
    (l.blurs(), l.stacks(), l.occludes())
}

#[test]
fn each_material_answers_exactly_its_predicate_group() {
    assert_eq!((MATERIAL_OPAQUE, MATERIAL_GLASS, MATERIAL_PLAIN), (0, 1, 2), "the wire's values");
    for level in [GLASS_PANEL, GLASS_DOCK, 0xff] {
        assert_eq!(answers(MATERIAL_OPAQUE, level), (false, false, true));
        assert_eq!(answers(MATERIAL_GLASS, level), (true, true, false));
        assert_eq!(answers(MATERIAL_PLAIN, level), (false, true, false));
    }
    // Over the whole byte: a material that occludes never stacks, and only what stacks blurs.
    for material in 0..=u8::MAX {
        let (blurs, stacks, occludes) = answers(material, GLASS_PANEL);
        assert!(!(stacks && occludes), "material {material}");
        assert!(!blurs || stacks, "material {material}");
    }
}

/// A byte no build knows (a newer or a hostile client) is no layer, no glass and no cover.
#[test]
fn test_reject_unknown_material_is_inert() {
    for material in 3..=u8::MAX {
        for level in [GLASS_PANEL, GLASS_DOCK, 0xff] {
            assert_eq!(answers(material, level), (false, false, false), "material {material}");
        }
    }
}
