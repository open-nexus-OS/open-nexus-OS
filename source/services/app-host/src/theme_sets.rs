// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: app-host's theme-token sets — base/dark/light, one accent-overridden snapshot per
//! palette entry and mode, and each one's solid-materials twin — and `tokens_for`, which picks
//! the set the pushed theme byte names; `icon_names` resolves the snapshot's icons byte (RFC-0083
//! amendment 2026-12-20). Out of `probe/env.rs` so the host tests reach it: every
//! table is sized by `ACCENT_PALETTE.len()`, so an appended accent can never fall back to the
//! built-in blue unseen (the board finding of 2026-12-20: teal, amber and graphite, the three
//! appended entries, painted blue — the tables held five).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `tests` below — every palette entry in both modes, translucent and solid; every icons byte

use nexus_display_proto::client_surface as wire;
use nexus_dsl_runtime::theme_tokens::{
    accent_color, AccentTokens, BaseTokens, DarkTokens, LightTokens, SolidTokens, Tokens,
    ACCENT_PALETTE,
};
use nexus_layout_types::Rgba8;

// Static theme token sets (ZSTs) → a runtime-selectable `&'static dyn Tokens`.
static BASE_TOKENS: BaseTokens = BaseTokens;
static DARK_TOKENS: DarkTokens = DarkTokens;
static LIGHT_TOKENS: LightTokens = LightTokens;

/// How many accents the palette names besides the built-in one (index 0).
const ACCENTS: usize = ACCENT_PALETTE.len();

/// One accent-overridden snapshot per palette entry in one mode (alloc-free — `tokens_for`
/// returns `&'static`). Index = palette index − 1.
const fn accented(base: &'static (dyn Tokens + Sync), dark: bool) -> [AccentTokens; ACCENTS] {
    let mut out = [AccentTokens { base, accent: Rgba8::new(0, 0, 0, 0) }; ACCENTS];
    let mut i = 0;
    while i < ACCENTS {
        out[i].accent = match accent_color(i as u8 + 1, dark) {
            Some(c) => c,
            // Unreachable for 1..=ACCENTS (`accent_color` covers the palette).
            None => Rgba8::new(0, 0, 0, 0),
        };
        i += 1;
    }
    out
}

/// The solid-materials twin of a set above (TASK-0337, `THEME_SOLID`: reduce transparency).
const fn solid(set: &'static [AccentTokens; ACCENTS]) -> [SolidTokens; ACCENTS] {
    let mut out = [SolidTokens { base: &set[0] }; ACCENTS];
    let mut i = 0;
    while i < ACCENTS {
        out[i] = SolidTokens { base: &set[i] };
        i += 1;
    }
    out
}

static ACCENTED_DARK: [AccentTokens; ACCENTS] = accented(&DARK_TOKENS, true);
static ACCENTED_LIGHT: [AccentTokens; ACCENTS] = accented(&LIGHT_TOKENS, false);
static SOLID_BASE: SolidTokens = SolidTokens { base: &BASE_TOKENS };
static SOLID_DARK: SolidTokens = SolidTokens { base: &DARK_TOKENS };
static SOLID_LIGHT: SolidTokens = SolidTokens { base: &LIGHT_TOKENS };
static SOLID_ACCENTED_DARK: [SolidTokens; ACCENTS] = solid(&ACCENTED_DARK);
static SOLID_ACCENTED_LIGHT: [SolidTokens; ACCENTS] = solid(&ACCENTED_LIGHT);

/// The token set for a PACKED wire theme byte (`mode | accent << 4`, plus the solid bit) — the
/// app renders with the SAME tokens the compositor pushed (dark desktop ⇒ dark app; user accent
/// ⇒ accented widgets). Index 0 or past the palette = the theme's built-in accent.
pub(crate) fn tokens_for(packed: u8) -> &'static dyn Tokens {
    let (mode, accent) = wire::unpack_theme(packed);
    let slot = (accent as usize).checked_sub(1).filter(|&i| i < ACCENTS);
    if wire::theme_is_solid(packed) {
        return match (mode, slot) {
            (wire::THEME_DARK, Some(i)) => &SOLID_ACCENTED_DARK[i],
            (wire::THEME_LIGHT, Some(i)) => &SOLID_ACCENTED_LIGHT[i],
            (wire::THEME_DARK, None) => &SOLID_DARK,
            (wire::THEME_LIGHT, None) => &SOLID_LIGHT,
            _ => &SOLID_BASE,
        };
    }
    match (mode, slot) {
        (wire::THEME_DARK, Some(i)) => &ACCENTED_DARK[i],
        (wire::THEME_LIGHT, Some(i)) => &ACCENTED_LIGHT[i],
        (wire::THEME_DARK, None) => &DARK_TOKENS,
        (wire::THEME_LIGHT, None) => &LIGHT_TOKENS,
        _ => &BASE_TOKENS,
    }
}

/// The `device.iconStyle` / `device.folderColor` names for the snapshot's icons byte: an index
/// past a table is that table's default name (`default`, `teal`), never a refusal.
pub(crate) fn icon_names(icons: u8) -> (&'static str, &'static str) {
    let (style, folder) = wire::unpack_icons(icons);
    (nexus_theme_tokens::icon_style_name(style), nexus_theme_tokens::folder_color(folder).0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_dsl_runtime::theme_tokens::{accent_index, ColorToken};

    /// Every palette entry paints its own accent in both modes, translucent and solid — the
    /// board's teal/amber/graphite fell back to the built-in blue (2026-12-20).
    #[test]
    fn every_palette_accent_paints_its_own_hue_in_both_modes_and_solid() {
        for (name, dark, light) in ACCENT_PALETTE {
            let idx = accent_index(name).expect("a palette name");
            for (mode, want) in [(wire::THEME_DARK, *dark), (wire::THEME_LIGHT, *light)] {
                let packed = wire::pack_theme(mode, idx);
                assert_eq!(
                    tokens_for(packed).color(ColorToken::Accent),
                    want,
                    "{name} mode {mode}"
                );
                let solid = packed | wire::THEME_SOLID;
                assert_eq!(tokens_for(solid).color(ColorToken::Accent), want, "{name} solid");
            }
        }
    }

    /// Index 0 and an index past the palette keep the built-in accent of the mode.
    #[test]
    fn the_built_in_accent_rides_index_zero_and_past_the_palette() {
        for mode in [wire::THEME_DARK, wire::THEME_LIGHT] {
            let builtin = tokens_for(wire::pack_theme(mode, 0)).color(ColorToken::Accent);
            let past = u8::try_from(ACCENTS + 1).expect("a small palette");
            assert_eq!(tokens_for(wire::pack_theme(mode, past)).color(ColorToken::Accent), builtin);
        }
    }

    /// Every icons byte resolves to a table name; an index past either table is its default.
    #[test]
    fn every_icons_byte_resolves_and_out_of_range_degrades_to_default() {
        use nexus_theme_tokens::{FOLDER_COLORS, ICON_STYLES};
        for byte in 0..=u8::MAX {
            let (si, fi) = wire::unpack_icons(byte);
            let style = ICON_STYLES.get(usize::from(si)).copied().unwrap_or(ICON_STYLES[0]);
            let folder = FOLDER_COLORS.get(usize::from(fi)).map_or(FOLDER_COLORS[0].0, |c| c.0);
            assert_eq!(icon_names(byte), (style, folder), "byte {byte:#04x}");
        }
        assert_eq!(icon_names(0), ("default", "teal"));
        assert_eq!(icon_names(wire::pack_icons(3, 5)), ("tinted", "graphite"));
        assert_eq!(icon_names(wire::pack_icons(0, 7)).1, "teal", "past FOLDER_COLORS");
    }
}
