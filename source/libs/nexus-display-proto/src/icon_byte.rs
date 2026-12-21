// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The icons byte the presentation snapshot carries (RFC-0083 `OP_SURFACE_SETTINGS`'s
//! `icons` tail, amendment 2026-12-20): the app-icon style in bits 0–1, the folder colour in
//! bits 2–4, bits 5–7 reserved (sent as 0, ignored on receive). The indices are positions in
//! `nexus-theme-tokens`' append-only `ICON_STYLES` / `FOLDER_COLORS`; an index past a table is
//! the resolver's to degrade, never a decode error. Re-exported by `client_surface` beside the
//! theme byte.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below

/// The icon-style field: bits 0–1.
pub const ICONS_STYLE_MASK: u8 = 0x03;
/// The folder-colour field: bits 2–4.
pub const ICONS_FOLDER_SHIFT: u8 = 2;
pub const ICONS_FOLDER_MASK: u8 = 0x07;

/// Packs an icon-style index and a folder-colour index into the icons byte; bits beyond each
/// field are dropped, the reserved bits 5–7 are sent as 0.
#[must_use]
pub const fn pack_icons(style: u8, folder: u8) -> u8 {
    (style & ICONS_STYLE_MASK) | ((folder & ICONS_FOLDER_MASK) << ICONS_FOLDER_SHIFT)
}

/// Splits the icons byte → `(style, folder)`; the reserved bits 5–7 are ignored.
#[must_use]
pub const fn unpack_icons(byte: u8) -> (u8, u8) {
    (byte & ICONS_STYLE_MASK, (byte >> ICONS_FOLDER_SHIFT) & ICONS_FOLDER_MASK)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field value round-trips, and nothing leaks into the reserved bits.
    #[test]
    fn every_style_and_folder_round_trips_without_reserved_bits() {
        for style in 0..4 {
            for folder in 0..8 {
                let byte = pack_icons(style, folder);
                assert_eq!(byte & 0xE0, 0, "reserved bits sent as 0");
                assert_eq!(unpack_icons(byte), (style, folder));
            }
        }
    }

    /// The reserved bits 5–7 never change what a receiver decodes.
    #[test]
    fn reserved_bits_never_change_the_unpacked_fields() {
        for byte in 0..=u8::MAX {
            assert_eq!(unpack_icons(byte), unpack_icons(byte & 0x1F), "byte {byte:#04x}");
        }
    }
}
