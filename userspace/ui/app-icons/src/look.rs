// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The four app-icon styles as plane layers (design artifacts: icon set, styles): which colour
//! every baked role takes, derived from the live accent (the tint) with the design's own colour
//! mixes. Standard is the art as designed; Getönt trims tile, ink and accent to the tint; Glas
//! is a frosted tile the ground shows through (the ground cut-outs are holes); Dunkel a dark tile
//! with light ink (holes too). One group per tile, overlay and rim, one for the symbol — each
//! laid over the ones before it, as the design's layers are.

use nexus_layout_types::{PlaneLayerSpec, Rgba8, MAX_PLANE_LAYERS};
use nexus_theme_tokens::{mix_oklab, mix_srgb, ICON_STYLES};

use crate::rams::{Role, ACCENT, GROUND, INK, RIM_ALPHA, TILE_BOTTOM, TILE_TOP};

/// An app-icon style (`nexus-theme-tokens::ICON_STYLES`, the same order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconStyle {
    Default,
    Dark,
    Clear,
    Tinted,
}

impl IconStyle {
    /// The style a name names; an unknown name is `Default` (degrade, never refuse).
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match ICON_STYLES.iter().position(|s| *s == name) {
            Some(1) => Self::Dark,
            Some(2) => Self::Clear,
            Some(3) => Self::Tinted,
            _ => Self::Default,
        }
    }
}

const fn rgb(c: [u8; 3]) -> Rgba8 {
    Rgba8::new(c[0], c[1], c[2], 255)
}

const fn alpha(c: Rgba8, a: u8) -> Rgba8 {
    Rgba8::new(c.r, c.g, c.b, a)
}

const WHITE: Rgba8 = Rgba8::new(255, 255, 255, 255);
const BLACK: Rgba8 = Rgba8::new(0, 0, 0, 255);

/// One step of a style's paint plan: the role, its top and bottom colour (`None` = a hole) and
/// whether it opens a group.
type Step = (Role, Option<(Rgba8, Rgba8)>, bool);

/// The layers one style colours an art's `roles` with (`roles[i]` is plane `i`), under the live
/// accent `tint`. A role the art does not carry (the micro's rim, a ground the symbol never
/// uses) contributes no layer.
#[must_use]
pub fn icon_layers(
    roles: &[Role],
    style: IconStyle,
    tint: Rgba8,
) -> ([PlaneLayerSpec; MAX_PLANE_LAYERS], u8) {
    let t = alpha(tint, 255);
    let tinted_tile = (mix_srgb(t, 84, WHITE), t);
    // (role, top/bottom, opens a group) in paint order; `None` = the role is a hole.
    let plan: [Step; 6] = match style {
        IconStyle::Default => [
            (Role::Tile, Some((rgb(TILE_TOP), rgb(TILE_BOTTOM))), true),
            (Role::Rim, Some(flat(alpha(rgb(INK), RIM_ALPHA))), true),
            (Role::Ink, Some(flat(rgb(INK))), true),
            (Role::Accent, Some(flat(rgb(ACCENT))), false),
            (Role::Ground, Some(flat(rgb(GROUND))), false),
            (Role::Ground, None, false),
        ],
        IconStyle::Tinted => [
            (Role::Tile, Some(tinted_tile), true),
            (Role::Rim, Some(flat(alpha(mix_srgb(t, 12, BLACK), RIM_ALPHA))), true),
            (Role::Ink, Some(flat(mix_srgb(t, 12, BLACK))), true),
            (Role::Accent, Some(flat(mix_srgb(t, 12, WHITE))), false),
            (Role::Ground, Some(flat(t)), false),
            (Role::Ground, None, false),
        ],
        IconStyle::Clear => [
            // The frosted overlay under the art, then the tinted tile at .46, the white rim.
            (Role::Tile, Some((alpha(WHITE, 97), alpha(WHITE, 15))), true),
            (Role::Tile, Some((alpha(tinted_tile.0, 117), alpha(tinted_tile.1, 117))), true),
            (Role::Rim, Some(flat(alpha(WHITE, 166))), true),
            (Role::Ink, Some(flat(mix_srgb(t, 12, BLACK))), true),
            (Role::Accent, Some(flat(mix_srgb(t, 12, WHITE))), false),
            (Role::Ground, None, false),
        ],
        IconStyle::Dark => [
            (
                Role::Tile,
                Some((
                    mix_srgb(t, 13, Rgba8::new(0x2E, 0x30, 0x40, 255)),
                    mix_srgb(t, 8, Rgba8::new(0x12, 0x13, 0x19, 255)),
                )),
                true,
            ),
            (Role::Rim, Some(flat(alpha(WHITE, 36))), true),
            (Role::Ink, Some(flat(mix_oklab(t, 6, Rgba8::new(0xF4, 0xF1, 0xEA, 255)))), true),
            (Role::Accent, Some(flat(mix_oklab(t, 78, WHITE))), false),
            (Role::Ground, None, false),
            (Role::Ground, None, false),
        ],
    };
    let mut out = [PlaneLayerSpec::EMPTY; MAX_PLANE_LAYERS];
    let mut len = 0usize;
    let mut pending_group = false;
    for (role, colour, opens) in plan {
        pending_group |= opens;
        let (Some((top, bottom)), Some(plane)) = (colour, roles.iter().position(|r| *r == role))
        else {
            continue;
        };
        out[len] = PlaneLayerSpec { plane: plane as u8, top, bottom, starts_group: pending_group };
        pending_group = false;
        len += 1;
    }
    (out, len as u8)
}

const fn flat(c: Rgba8) -> (Rgba8, Rgba8) {
    (c, c)
}
