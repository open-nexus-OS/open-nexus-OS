// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The Rams family's palette (design artifacts: icon set) — ONE copy for the build script (its
// asset gate and self-check, `include!`d there) and the library (the styles in `look.rs`). Plain
// consts, no inner docs: this file is included into a build script.

/// Each colour role a baked icon carries, by plane. The order is the plane order the bake writes
/// and the look reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The background's tile (its gradient fill), its own coverage.
    Tile,
    /// The background's inner rim (a stroke), its own coverage.
    Rim,
    /// The symbol's ink.
    Ink,
    /// The symbol's one accent.
    Accent,
    /// The symbol's ground-coloured cut-outs (a hole in Glas and Dunkel).
    Ground,
}

/// The tile's vertical gradient, top and bottom (RGB).
pub const TILE_TOP: [u8; 3] = [0xDC, 0xD8, 0xCE];
pub const TILE_BOTTOM: [u8; 3] = [0xC9, 0xC4, 0xB8];
/// The ink, the accent and the ground (RGB).
pub const INK: [u8; 3] = [0x1C, 0x1B, 0x19];
pub const ACCENT: [u8; 3] = [0x0E, 0x7C, 0x7B];
pub const GROUND: [u8; 3] = [0xDC, 0xD8, 0xCE];
/// The rim's alpha as designed: ink at .12.
pub const RIM_ALPHA: u8 = 31;
