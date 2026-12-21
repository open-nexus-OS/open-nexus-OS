// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The appearance vocabularies beside the accent palette (Settings › Personalisierung ›
//! Erscheinungsbild): the app-icon styles and the folder colours. Both are APPEND-ONLY — an
//! entry's position is its index in the presentation snapshot's `icons` byte (RFC-0083), while
//! settingsd persists the NAME — exactly like `ACCENT_PALETTE`.

use nexus_layout_types::Rgba8;

/// The app-icon styles (design artifacts: icon set): `default` as designed, `dark` a dark tile
/// with a light symbol, `clear` frosted glass the ground shows through, `tinted` a tile in the
/// accent. Index = the `icons` byte's bits 0–1.
pub const ICON_STYLES: &[&str] = &["default", "dark", "clear", "tinted"];

/// One folder colour: its name and its two plates — the back (with the tab) in the light tint,
/// the front in the base colour — or `None` for `accent`, which takes the live accent (the back
/// at half its alpha).
pub type FolderColor = (&'static str, Option<(Rgba8, Rgba8)>);

/// The folder colours (design artifacts: settings, Ordnerfarbe), in the design's order; `teal`
/// ("Standard") is the default. Index = the `icons` byte's bits 2–4.
pub const FOLDER_COLORS: &[FolderColor] = &[
    ("teal", Some((Rgba8::new(0x7A, 0xF8, 0xD8, 255), Rgba8::new(0x14, 0xB8, 0xA6, 255)))),
    ("accent", None),
    ("violet", Some((Rgba8::new(0xC4, 0xB0, 0xFD, 255), Rgba8::new(0x8B, 0x5C, 0xF6, 255)))),
    ("amber", Some((Rgba8::new(0xFC, 0xD6, 0x8A, 255), Rgba8::new(0xF5, 0x9E, 0x0B, 255)))),
    ("rose", Some((Rgba8::new(0xF9, 0xA8, 0xD0, 255), Rgba8::new(0xEC, 0x48, 0x99, 255)))),
    ("graphite", Some((Rgba8::new(0xA8, 0xB3, 0xC4, 255), Rgba8::new(0x64, 0x74, 0x8B, 255)))),
];

// The `icons` byte gives the style two bits and the folder three.
const _: () = assert!(ICON_STYLES.len() <= 4);
const _: () = assert!(FOLDER_COLORS.len() <= 8);

/// Index of an icon-style name; `None` for an unknown name.
#[must_use]
pub fn icon_style_index(name: &str) -> Option<u8> {
    ICON_STYLES.iter().position(|s| *s == name).map(|i| i as u8)
}

/// Index of a folder-colour name; `None` for an unknown name.
#[must_use]
pub fn folder_color_index(name: &str) -> Option<u8> {
    FOLDER_COLORS.iter().position(|(n, _)| *n == name).map(|i| i as u8)
}

/// The icon-style name at `index`; past the table = `default`.
#[must_use]
pub fn icon_style_name(index: u8) -> &'static str {
    ICON_STYLES.get(usize::from(index)).copied().unwrap_or(ICON_STYLES[0])
}

/// The folder colour at `index`; past the table = `teal`.
#[must_use]
pub fn folder_color(index: u8) -> FolderColor {
    FOLDER_COLORS.get(usize::from(index)).copied().unwrap_or(FOLDER_COLORS[0])
}

/// The two plates of a folder in `color` under the live `accent`: `(back, front)`.
#[must_use]
pub fn folder_plates(color: FolderColor, accent: Rgba8) -> (Rgba8, Rgba8) {
    match color.1 {
        Some(pair) => pair,
        None => (Rgba8::new(accent.r, accent.g, accent.b, accent.a / 2), accent),
    }
}
