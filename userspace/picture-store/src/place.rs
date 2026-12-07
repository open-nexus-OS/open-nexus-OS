// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: where a picture lies in its box (RFC-0123 §5) — pure arithmetic. A picture is
//! FITTED into its box (`Fit::Contain`: all of it, never enlarged; `Fit::Cover`: the box
//! filled, the overhang cut), then shown at `zoom` percent of that fitted size. What is
//! smaller than the box is centred; what is larger is moved by the pan, held inside its
//! edges. The fit rule is the decoder's own (`picture-decode`), to the pixel: a picture
//! decoded for a box is the picture this module places.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; `tests/fit_is_the_decoders.rs`

/// How a picture is fitted into its box before the zoom.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Fit {
    /// All of the picture, never enlarged.
    #[default]
    Contain,
    /// The box filled; what hangs over is cut.
    Cover,
}

/// The zoom at which a picture is as it was fitted.
pub const ZOOM_FITTED: u16 = 100;
/// The largest zoom a view takes.
pub const ZOOM_MAX: u16 = 6400;

/// A picture in a box: the box, the fit and the zoom (percent of the fitted size).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct View {
    pub box_w: u32,
    pub box_h: u32,
    pub fit: Fit,
    pub zoom: u16,
}

/// Where the shown picture lies: its size, and its top-left corner relative to the box's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Placement {
    pub shown: (u32, u32),
    pub x: i32,
    pub y: i32,
}

/// `value * num / den`, rounded, at least 1.
fn scale(value: u32, num: u64, den: u64) -> u32 {
    let scaled = (u64::from(value) * num + den / 2) / den.max(1);
    scaled.clamp(1, u64::from(u32::MAX)) as u32
}

/// The size `natural` is fitted to in a box. `Contain` is the decoder's rule: the side that
/// limits keeps its box size, the other follows the shape, and nothing is enlarged.
#[must_use]
pub fn fitted(natural: (u32, u32), boxed: (u32, u32), fit: Fit) -> (u32, u32) {
    let (pw, ph) = (u64::from(natural.0.max(1)), u64::from(natural.1.max(1)));
    match fit {
        Fit::Contain => {
            let (bw, bh) = (u64::from(boxed.0.min(natural.0)), u64::from(boxed.1.min(natural.1)));
            if pw * bh <= bw * ph {
                (((pw * bh + ph / 2) / ph).clamp(1, bw.max(1)) as u32, bh.max(1) as u32)
            } else {
                (bw.max(1) as u32, ((ph * bw + pw / 2) / pw).clamp(1, bh.max(1)) as u32)
            }
        }
        Fit::Cover => {
            let (bw, bh) = (u64::from(boxed.0.max(1)), u64::from(boxed.1.max(1)));
            // The side that fills the box last sets the scale.
            if pw * bh <= bw * ph {
                (bw as u32, scale(natural.1, bw, pw))
            } else {
                (scale(natural.0, bh, ph), bh as u32)
            }
        }
    }
}

/// The zoom (percent of the fitted size) at which one pixel of the picture is one pixel of
/// the screen.
#[must_use]
pub fn actual_zoom(natural: (u32, u32), view: View) -> u16 {
    let fit = fitted(natural, (view.box_w, view.box_h), view.fit);
    let percent = (u64::from(natural.0) * 100 + u64::from(fit.0) / 2) / u64::from(fit.0.max(1));
    percent.clamp(1, u64::from(ZOOM_MAX)) as u16
}

/// The largest pan of a picture `shown` wide in a box `boxed` wide.
const fn slack(shown: u32, boxed: u32) -> i32 {
    shown.saturating_sub(boxed) as i32
}

/// A pan held inside the picture's edges.
#[must_use]
pub fn clamp_pan(shown: (u32, u32), view: View, pan: (i32, i32)) -> (i32, i32) {
    (pan.0.clamp(0, slack(shown.0, view.box_w)), pan.1.clamp(0, slack(shown.1, view.box_h)))
}

/// Where `natural` lies in `view`, moved by `pan` (pixels of the shown picture hidden left
/// of and above the box). A pan of `None` is the middle.
#[must_use]
pub fn place(natural: (u32, u32), view: View, pan: Option<(i32, i32)>) -> Placement {
    let fit = fitted(natural, (view.box_w, view.box_h), view.fit);
    let zoom = u64::from(if view.zoom == 0 { ZOOM_FITTED } else { view.zoom.min(ZOOM_MAX) });
    let shown = if zoom == u64::from(ZOOM_FITTED) {
        fit
    } else {
        let zoomed = (scale(fit.0, zoom, 100), scale(fit.1, zoom, 100));
        // A whole percentage rarely lands on the picture's own size: within half a percent of
        // it, it IS that size — one pixel of the picture on one of the screen, unscaled.
        if u64::from(zoomed.0.abs_diff(natural.0)) * 200 <= u64::from(natural.0) {
            (natural.0.max(1), natural.1.max(1))
        } else {
            zoomed
        }
    };
    let middle = (slack(shown.0, view.box_w) / 2, slack(shown.1, view.box_h) / 2);
    let pan = clamp_pan(shown, view, pan.unwrap_or(middle));
    let axis = |shown: u32, boxed: u32, pan: i32| {
        if shown <= boxed {
            ((boxed - shown) / 2) as i32
        } else {
            -pan
        }
    };
    Placement { shown, x: axis(shown.0, view.box_w, pan.0), y: axis(shown.1, view.box_h, pan.1) }
}

impl Placement {
    /// The part of the shown picture inside the box: `(x, y, w, h)` in the shown picture.
    #[must_use]
    pub fn seen(&self, view: View) -> (u32, u32, u32, u32) {
        let (x, y) = ((-self.x).max(0) as u32, (-self.y).max(0) as u32);
        (x, y, (self.shown.0 - x).min(view.box_w), (self.shown.1 - y).min(view.box_h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: View = View { box_w: 870, box_h: 480, fit: Fit::Contain, zoom: 100 };

    #[test]
    fn a_picture_is_fitted_and_centred_and_never_enlarged() {
        // A landscape photograph: the height limits.
        let p = place((6000, 4000), WINDOW, None);
        assert_eq!(p, Placement { shown: (720, 480), x: 75, y: 0 });
        // A portrait one.
        assert_eq!(place((4000, 6000), WINDOW, None).shown, (320, 480));
        // A picture smaller than the box keeps its size.
        assert_eq!(
            place((200, 100), WINDOW, None),
            Placement { shown: (200, 100), x: 335, y: 190 }
        );
    }

    #[test]
    fn cover_fills_the_box_and_cuts_the_overhang_in_the_middle() {
        let view = View { box_w: 160, box_h: 160, fit: Fit::Cover, zoom: 100 };
        let p = place((6000, 4000), view, None);
        assert_eq!(p.shown, (240, 160));
        assert_eq!((p.x, p.y), (-40, 0));
        assert_eq!(p.seen(view), (40, 0, 160, 160));
        // A small picture is enlarged to fill.
        assert_eq!(place((40, 20), view, None).shown, (320, 160));
    }

    #[test]
    fn zoom_is_a_percentage_of_the_fitted_size_and_the_pan_stays_inside() {
        let view = View { zoom: 200, ..WINDOW };
        let middle = place((6000, 4000), view, None);
        assert_eq!(middle.shown, (1440, 960));
        assert_eq!((middle.x, middle.y), (-285, -240));
        // Panned past the edges: held at them.
        let far = place((6000, 4000), view, Some((10_000, -5)));
        assert_eq!((far.x, far.y), (-570, 0));
        assert_eq!(far.seen(view), (570, 0, 870, 480));
        // Zoomed out, the picture is smaller than the box in both axes: centred, no pan.
        let small = place((6000, 4000), View { zoom: 25, ..WINDOW }, Some((50, 50)));
        assert_eq!(small, Placement { shown: (180, 120), x: 345, y: 180 });
        // Zero reads as fitted.
        assert_eq!(place((6000, 4000), View { zoom: 0, ..WINDOW }, None).shown, (720, 480));
    }

    #[test]
    fn the_actual_zoom_is_where_a_pixel_is_a_pixel() {
        assert_eq!(actual_zoom((6000, 4000), WINDOW), 833);
        assert_eq!(actual_zoom((200, 100), WINDOW), 100);
        let view = View { zoom: actual_zoom((6000, 4000), WINDOW), ..WINDOW };
        assert_eq!(place((6000, 4000), view, None).shown, (6000, 4000));
    }

    #[test]
    fn a_box_without_area_and_a_picture_without_one_place_without_a_fault() {
        let none = View { box_w: 0, box_h: 0, fit: Fit::Contain, zoom: 100 };
        assert_eq!(place((10, 10), none, None).shown, (1, 1));
        assert_eq!(place((0, 0), WINDOW, None).shown, (1, 1));
        let cover = View { fit: Fit::Cover, ..none };
        assert_eq!(place((10, 10), cover, None).shown, (1, 1));
    }
}
