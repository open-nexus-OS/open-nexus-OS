// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an app gives its surface another size inside the buffer it already has (RFC-0114 §3,
//! ADR-0119). `OP_SURFACE_RESIZE` names the surface's next geometry; windowd stages it, and the
//! surface's next accepted present commits it together with the layer tree sent after it. A size
//! the buffer does not hold is a new surface (`OP_SURFACE_CREATE`), as before. Taken: no ack.
//! Refused: `encode_surface_ack(OP_SURFACE_RESIZE, status, surface_id)`, and nothing changed.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below + windowd `client_surface` host tests
//!
//! The decode checks the shape alone. Whose surface it is, whether its buffer holds the size and
//! whether the window may have it are windowd's to check.

use crate::envelope::{has_op, header, HEADER_LEN};

/// app → windowd: the surface's next geometry inside its buffer ([`SurfaceResize`]).
pub const OP_SURFACE_RESIZE: u8 = 42;

pub const SURFACE_RESIZE_FRAME_LEN: usize = HEADER_LEN + 12;

/// The geometry of `OP_SURFACE_RESIZE`: what `SURFACE_CREATE` says about a surface's size. The
/// buffer's stride, columns and rows are the buffer's and do not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceResize {
    pub surface_id: u32,
    pub width: u16,
    pub height: u16,
    /// Base rows and store rows of one slot (RFC-0109); `height` = no store.
    pub rows: u16,
    /// The store's columns; 0 = no store.
    pub store_w: u16,
}

/// Whether a surface of this shape can exist, for a create and for a resize, on the wire and in
/// windowd: the rows hold the base and stay inside [`crate::surface_layers::MAX_SURFACE_ROWS`],
/// the store lies inside the surface's columns, and there is a store exactly when there are rows
/// for it.
#[must_use]
pub const fn surface_shape_ok(width: u16, height: u16, rows: u16, store_w: u16) -> bool {
    rows >= height
        && rows <= crate::surface_layers::MAX_SURFACE_ROWS
        && store_w <= width
        && (rows > height) == (store_w > 0)
}

#[must_use]
pub fn encode_surface_resize(r: &SurfaceResize) -> [u8; SURFACE_RESIZE_FRAME_LEN] {
    let mut f = [0u8; SURFACE_RESIZE_FRAME_LEN];
    f[..HEADER_LEN].copy_from_slice(&header(OP_SURFACE_RESIZE));
    f[4..8].copy_from_slice(&r.surface_id.to_le_bytes());
    f[8..10].copy_from_slice(&r.width.to_le_bytes());
    f[10..12].copy_from_slice(&r.height.to_le_bytes());
    f[12..14].copy_from_slice(&r.rows.to_le_bytes());
    f[14..16].copy_from_slice(&r.store_w.to_le_bytes());
    f
}

/// Length-exact; a shape no surface can have is malformed.
#[must_use]
pub fn decode_surface_resize(frame: &[u8]) -> Option<SurfaceResize> {
    if !has_op(frame, OP_SURFACE_RESIZE) || frame.len() != SURFACE_RESIZE_FRAME_LEN {
        return None;
    }
    let u16_at = |at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]);
    let r = SurfaceResize {
        surface_id: u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]),
        width: u16_at(8),
        height: u16_at(10),
        rows: u16_at(12),
        store_w: u16_at(14),
    };
    surface_shape_ok(r.width, r.height, r.rows, r.store_w).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_surface::OP_SURFACE_PRESENT;
    use crate::surface_layers::MAX_SURFACE_ROWS;

    const PLAIN: SurfaceResize =
        SurfaceResize { surface_id: 0x0001_0F26, width: 960, height: 600, rows: 600, store_w: 0 };

    fn decoded(r: SurfaceResize) -> Option<SurfaceResize> {
        decode_surface_resize(&encode_surface_resize(&r))
    }

    #[test]
    fn the_resize_round_trips() {
        assert_eq!(decoded(PLAIN), Some(PLAIN));
        let with_store = SurfaceResize { rows: MAX_SURFACE_ROWS, store_w: 960, ..PLAIN };
        assert_eq!(decoded(with_store), Some(with_store));
    }

    #[test]
    fn test_reject_resize_wrong_length() {
        let f = encode_surface_resize(&PLAIN);
        for n in 0..f.len() {
            assert_eq!(decode_surface_resize(&f[..n]), None, "{n} bytes");
        }
        let mut longer = [0u8; SURFACE_RESIZE_FRAME_LEN + 1];
        longer[..f.len()].copy_from_slice(&f);
        assert_eq!(decode_surface_resize(&longer), None);
        let mut other = f;
        other[3] = OP_SURFACE_PRESENT;
        assert_eq!(decode_surface_resize(&other), None, "another op");
    }

    #[test]
    fn test_reject_resize_malformed_shape() {
        for (what, r) in [
            ("rows below the height", SurfaceResize { rows: 599, ..PLAIN }),
            ("past the cap", SurfaceResize { rows: MAX_SURFACE_ROWS + 1, store_w: 16, ..PLAIN }),
            ("a store wider than it", SurfaceResize { rows: 700, store_w: 961, ..PLAIN }),
            ("rows without a store", SurfaceResize { rows: 700, ..PLAIN }),
            ("a store without rows", SurfaceResize { store_w: 16, ..PLAIN }),
        ] {
            assert_eq!(decoded(r), None, "{what}");
        }
    }
}
