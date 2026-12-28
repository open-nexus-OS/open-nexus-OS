// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What the app answers when windowd asks for a size (ADR-0119) — the pure part: a size
//! the surface's buffer holds is answered in place (`OP_SURFACE_RESIZE`, then the frame that
//! commits it), a size past it, and one asked with `RECT_REMAKE`, with a new surface. windowd has
//! one size under way and waits for its answer, so every rect gets one — also a rect that changes
//! nothing. The loop's part is `probe/surface.rs`.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests below incl. `test_reject_*`
//! ADR: docs/adr/0119-a-window-is-resized-by-a-conversation-the-frame-follows-the-pointer-the-app-answers-the-latest-size.md

use nexus_display_proto::client_surface as wire;
use nexus_display_proto::surface_resize::surface_shape_ok;

/// One `OP_SURFACE_RECT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Asked {
    flags: u16,
    /// The rows the page keeps clear at its top.
    pub(crate) inset: u16,
    pub(crate) w: u16,
    pub(crate) h: u16,
}

impl Asked {
    pub(crate) fn of(frame: &[u8]) -> Option<Self> {
        let (flags, inset, w, h) = wire::decode_surface_rect(frame)?;
        Some(Self { flags, inset, w, h })
    }

    /// The frame it came as.
    pub(crate) fn frame(&self) -> [u8; wire::SURFACE_RECT_FRAME_LEN] {
        wire::encode_surface_rect(self.flags, self.inset, self.w, self.h)
    }

    /// `later` came while this one still waited: one answer serves both — the later size, with a
    /// new surface when either asked for one.
    pub(crate) fn then(self, later: Self) -> Self {
        Self { flags: self.flags | later.flags, ..later }
    }

    /// Whether a new surface is asked for even when the buffer holds the size.
    pub(crate) fn remake(&self) -> bool {
        self.flags & wire::RECT_REMAKE != 0
    }
}

/// The geometry that gives surface `id` the size `(w, h)` with a store of `(rows, width)` inside
/// its buffer of `(width, rows)`. `None`: the buffer does not hold it — a new surface.
pub(crate) fn in_place(
    id: u32,
    (w, h): (u32, u32),
    (rows, store_w): (u32, u16),
    buffer: (u32, u32),
) -> Option<wire::SurfaceResize> {
    if w > buffer.0 || rows > buffer.1 {
        return None;
    }
    let px = |v: u32| u16::try_from(v).ok();
    let r = wire::SurfaceResize {
        surface_id: id,
        width: px(w)?,
        height: px(h)?,
        rows: px(rows)?,
        store_w,
    };
    surface_shape_ok(r.width, r.height, r.rows, r.store_w).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: u32 = 7;
    /// A buffer of the class above 960 columns, with room for a store.
    const BUFFER: (u32, u32) = (1024, 1800);

    fn asked(flags: u16, w: u16, h: u16) -> Asked {
        Asked::of(&wire::encode_surface_rect(flags, 0, w, h)).expect("a rect")
    }

    #[test]
    fn a_size_that_fits_the_buffer_is_resized_in_place() {
        for (w, h) in [(960, 600), (1024, 600), (320, 240)] {
            let r = in_place(ID, (w, h), (h + 700, w as u16), BUFFER).expect("it fits");
            assert_eq!((r.surface_id, u32::from(r.width), u32::from(r.height)), (ID, w, h));
            assert_eq!((u32::from(r.rows), u32::from(r.store_w)), (h + 700, w));
        }
        // Without a store: the base alone.
        assert!(in_place(ID, (960, 600), (600, 0), BUFFER).is_some());
    }

    #[test]
    fn a_size_past_the_buffer_is_made_anew() {
        assert_eq!(in_place(ID, (1025, 600), (1300, 960), BUFFER), None, "a column too many");
        assert_eq!(in_place(ID, (960, 600), (1801, 960), BUFFER), None, "a row too many");
    }

    #[test]
    fn test_reject_a_shape_no_surface_can_have() {
        for (what, size, store) in [
            ("a store wider than the surface", (960, 600), (1300, 961)),
            ("rows without a store", (960, 600), (1300, 0)),
            ("a store without rows", (960, 600), (600, 960)),
            ("rows below the base", (960, 600), (599, 0)),
        ] {
            assert_eq!(in_place(ID, size, store, BUFFER), None, "{what}");
        }
    }

    #[test]
    fn a_remake_is_made_anew_even_when_it_fits() {
        assert!(asked(wire::RECT_REMAKE, 960, 600).remake());
        assert!(!asked(0, 960, 600).remake());
    }

    /// windowd has at most one size under way and one remake beside it: whichever order they
    /// come in while the app waits for something else, one answer serves both.
    #[test]
    fn every_rect_is_answered_once() {
        let (size, remake) = (asked(0, 700, 500), asked(wire::RECT_REMAKE, 960, 600));
        let both = remake.then(size);
        assert_eq!((both.w, both.h, both.remake()), (700, 500, true), "the later size, anew");
        let both = size.then(remake);
        assert_eq!((both.w, both.h, both.remake()), (960, 600, true));
        // The stash is replayed as the frame it was.
        assert_eq!(Asked::of(&both.frame()), Some(both));
    }
}
