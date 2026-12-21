// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Plane-coloured art (`ShapeKind::Planes`, the app-icon styles and the folder colour): an art
//! baked as one coverage plane per colour role, coloured per layer at paint time. A layer names
//! its plane and a vertical gradient (`top` at the first row, `bottom` at the last); layers of
//! one group add, each group lays over the ones before it, the result lays over the canvas once
//! (`nexus-paint-kernels::planes`).

use crate::Rgba8;

/// The most layers one art is coloured with (equals `nexus-paint-kernels::planes::MAX_LAYERS`).
pub const MAX_PLANE_LAYERS: usize = 6;

/// One coloured layer of a plane art.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaneLayerSpec {
    /// The plane whose weights it is laid with.
    pub plane: u8,
    /// Its straight colour at the art's first and last row (equal for a flat colour).
    pub top: Rgba8,
    pub bottom: Rgba8,
    /// Whether it opens a new group (the first layer always does).
    pub starts_group: bool,
}

impl PlaneLayerSpec {
    /// An unused slot (plane 0, clear).
    pub const EMPTY: Self = Self {
        plane: 0,
        top: Rgba8::new(0, 0, 0, 0),
        bottom: Rgba8::new(0, 0, 0, 0),
        starts_group: false,
    };
}

/// A baked plane art and the layers that colour it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaneArt {
    pub w: u16,
    pub h: u16,
    /// `w × h` bytes per plane, the planes one after another.
    pub coverage: &'static [u8],
    pub layers: [PlaneLayerSpec; MAX_PLANE_LAYERS],
    /// How many of `layers` are used.
    pub len: u8,
}

impl PlaneArt {
    /// The layers in use.
    #[must_use]
    pub fn used(&self) -> &[PlaneLayerSpec] {
        &self.layers[..usize::from(self.len).min(MAX_PLANE_LAYERS)]
    }
}
