// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which pieces of a picture a view needs (RFC-0123 §2, §3) — pure. A picture whose
//! shown size is small is decoded in ONE piece at that size. A larger one keeps its fitted
//! whole as the base (what is seen at once, and under every tile until it arrives) and is
//! decoded in TILES of the shown picture: the ones inside the box first, the ring around
//! them at the lower class. Nothing is decoded larger than the picture itself: shown beyond
//! its own size, its pixels are the painter's to enlarge.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below

use alloc::vec::Vec;

use crate::place::{fitted, place, Fit, View, ZOOM_FITTED};

/// A tile's edge, in pixels of the decoded picture.
pub const TILE: u32 = 512;
/// A shown picture of up to this many pixels is decoded in one piece.
pub const WHOLE_MAX_PIXELS: u64 = 3 << 20;
/// Tiles asked for beyond the seen ones, on every side.
pub const RING: u32 = 1;

/// A window of a scaled picture: `(x, y, w, h)`.
pub type Window = (u32, u32, u32, u32);

/// One decode to ask for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ask {
    /// The size the whole picture is brought to — or, `exact` unset, the box it is fitted in.
    pub scaled: (u32, u32),
    pub exact: bool,
    /// The part of the scaled picture wanted; `None`: all of it.
    pub window: Option<Window>,
    /// Not seen yet (the ring): the lower class.
    pub near: bool,
}

/// What a view needs next.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Need {
    /// The picture's own size first (its headers).
    Facts,
    /// These, in this order; empty: everything is there.
    Decode(Vec<Ask>),
}

/// The size a picture shown `shown` large is decoded at: never beyond its own.
#[must_use]
pub fn decoded(natural: (u32, u32), shown: (u32, u32)) -> (u32, u32) {
    if shown.0 >= natural.0 || shown.1 >= natural.1 {
        (natural.0.max(1), natural.1.max(1))
    } else {
        shown
    }
}

/// `value` of a picture `from` wide, in one `to` wide.
fn mapped(value: u32, from: u32, to: u32) -> u32 {
    (u64::from(value) * u64::from(to) / u64::from(from.max(1))) as u32
}

/// What `view` needs of a picture of size `natural` (unknown: `None`), panned by `pan`.
/// `have(scaled, window)` says which whole or tile is there already.
#[must_use]
pub fn needs(
    natural: Option<(u32, u32)>,
    view: View,
    pan: Option<(i32, i32)>,
    have: &dyn Fn((u32, u32), Window) -> bool,
) -> Need {
    let Some(natural) = natural else {
        let plain = view.fit == Fit::Contain && (view.zoom == 0 || view.zoom == ZOOM_FITTED);
        return if plain {
            // Fitted into the box by the decoder itself: the picture's size comes with it.
            let fit =
                Ask { scaled: (view.box_w, view.box_h), exact: false, window: None, near: false };
            Need::Decode(alloc::vec![fit])
        } else {
            Need::Facts
        };
    };
    let placed = place(natural, view, pan);
    let size = decoded(natural, placed.shown);
    let whole = |scaled: (u32, u32)| (0, 0, scaled.0, scaled.1);
    let mut asks = Vec::new();
    let mut ask = |scaled: (u32, u32), window: Option<Window>, near: bool| {
        if !have(scaled, window.unwrap_or(whole(scaled))) {
            asks.push(Ask { scaled, exact: true, window, near });
        }
    };
    if u64::from(size.0) * u64::from(size.1) <= WHOLE_MAX_PIXELS {
        ask(size, None, false);
        return Need::Decode(asks);
    }
    // The base: the picture as it is fitted, seen at once and under every tile.
    let base = decoded(natural, fitted(natural, (view.box_w, view.box_h), view.fit));
    if u64::from(base.0) * u64::from(base.1) <= WHOLE_MAX_PIXELS {
        ask(base, None, false);
    }
    // The seen window, in the decoded picture's pixels, as a range of tiles.
    let (sx, sy, sw, sh) = placed.seen(view);
    let (x0, y0) = (mapped(sx, placed.shown.0, size.0), mapped(sy, placed.shown.1, size.1));
    let (x1, y1) = (
        mapped(sx + sw, placed.shown.0, size.0).clamp(x0 + 1, size.0),
        mapped(sy + sh, placed.shown.1, size.1).clamp(y0 + 1, size.1),
    );
    let (cols, rows) = (size.0.div_ceil(TILE), size.1.div_ceil(TILE));
    let (c0, r0, c1, r1) = (x0 / TILE, y0 / TILE, (x1 - 1) / TILE, (y1 - 1) / TILE);
    let tile = |c: u32, r: u32| {
        (c * TILE, r * TILE, TILE.min(size.0 - c * TILE), TILE.min(size.1 - r * TILE))
    };
    for r in r0..=r1 {
        for c in c0..=c1 {
            ask(size, Some(tile(c, r)), false);
        }
    }
    let (rc0, rr0) = (c0.saturating_sub(RING), r0.saturating_sub(RING));
    let (rc1, rr1) = ((c1 + RING).min(cols - 1), (r1 + RING).min(rows - 1));
    for r in rr0..=rr1 {
        for c in rc0..=rc1 {
            if !(r0..=r1).contains(&r) || !(c0..=c1).contains(&c) {
                ask(size, Some(tile(c, r)), true);
            }
        }
    }
    Need::Decode(asks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: View = View { box_w: 870, box_h: 480, fit: Fit::Contain, zoom: 100 };
    const NOTHING: &dyn Fn((u32, u32), Window) -> bool = &|_, _| false;

    fn asks(need: Need) -> Vec<Ask> {
        match need {
            Need::Decode(asks) => asks,
            Need::Facts => panic!("facts"),
        }
    }

    #[test]
    fn an_unknown_picture_is_fitted_by_the_decoder_or_asked_for_its_size() {
        let fit = asks(needs(None, WINDOW, None, NOTHING));
        assert_eq!(fit, [Ask { scaled: (870, 480), exact: false, window: None, near: false }]);
        assert_eq!(needs(None, View { zoom: 200, ..WINDOW }, None, NOTHING), Need::Facts);
        assert_eq!(needs(None, View { fit: Fit::Cover, ..WINDOW }, None, NOTHING), Need::Facts);
    }

    #[test]
    fn a_small_shown_picture_is_one_piece_at_its_shown_size() {
        let one = asks(needs(Some((6000, 4000)), WINDOW, None, NOTHING));
        assert_eq!(one, [Ask { scaled: (720, 480), exact: true, window: None, near: false }]);
        // There already: nothing to ask.
        let have: &dyn Fn((u32, u32), Window) -> bool =
            &|s, w| (s, w) == ((720, 480), (0, 0, 720, 480));
        assert_eq!(needs(Some((6000, 4000)), WINDOW, None, have), Need::Decode(Vec::new()));
        // Twice the fitted size is still one piece (1440 x 960).
        let two = asks(needs(Some((6000, 4000)), View { zoom: 200, ..WINDOW }, None, NOTHING));
        assert_eq!(two.len(), 1);
        assert_eq!(two[0].scaled, (1440, 960));
    }

    #[test]
    fn a_large_shown_picture_is_its_base_and_the_tiles_of_the_seen_window() {
        // 1:1 of a 24 MP picture, in the middle.
        let view = View { zoom: 833, ..WINDOW };
        let all = asks(needs(Some((6000, 4000)), view, None, NOTHING));
        assert_eq!(all[0], Ask { scaled: (720, 480), exact: true, window: None, near: false });
        let seen: Vec<_> = all.iter().filter(|a| a.window.is_some() && !a.near).collect();
        let ring: Vec<_> = all.iter().filter(|a| a.near).collect();
        // The seen window 870 x 480 from (2565, 1760): columns 5..=6, rows 3..=4.
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0].window, Some((2560, 1536, 512, 512)));
        assert!(seen.iter().all(|a| a.scaled == (6000, 4000) && a.exact));
        assert_eq!(ring.len(), 4 * 4 - 4);
        // Every tile lies inside the picture, the last column and row cut to it.
        let corner = View { zoom: 833, ..WINDOW };
        let at_end = asks(needs(Some((6000, 4000)), corner, Some((i32::MAX, i32::MAX)), NOTHING));
        for a in at_end.iter().filter_map(|a| a.window) {
            assert!(a.0 + a.2 <= 6000 && a.1 + a.3 <= 4000 && a.2 > 0 && a.3 > 0, "{a:?}");
        }
        assert!(at_end.iter().any(|a| a.window == Some((5632, 3584, 368, 416))));
    }

    #[test]
    fn shown_beyond_its_own_size_a_picture_is_decoded_at_its_own() {
        // A 200 x 100 picture at 400 %: one piece, its own size.
        let small = asks(needs(Some((200, 100)), View { zoom: 400, ..WINDOW }, None, NOTHING));
        assert_eq!(small, [Ask { scaled: (200, 100), exact: true, window: None, near: false }]);
        // A 24 MP picture at 1600 % of its fitted size: tiles of the picture itself.
        let deep = asks(needs(Some((6000, 4000)), View { zoom: 1600, ..WINDOW }, None, NOTHING));
        assert!(deep.iter().filter(|a| a.window.is_some()).all(|a| a.scaled == (6000, 4000)));
        // 11520 shown pixels wide, 870 seen: about 453 of the picture's — one or two tiles.
        assert!(deep.iter().filter(|a| a.window.is_some() && !a.near).count() <= 4);
    }
}
