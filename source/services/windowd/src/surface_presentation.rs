// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The DECLARATIVE window-presentation SSOT (RFC-0065 / Umbau #17).
//! windowd is a pure compositor SERVICE — it must NOT know "this surface is the
//! desktop / a chat window / an app". Each client surface DECLARES its intent
//! (`OP_SURFACE_INTENT`: style/level/mode/resizable); the shell environment
//! supplies a windowing POLICY (the shell profile). This module is the ONE
//! host-tested place that resolves `intent ⟂ policy` into the concrete
//! compositing properties windowd acts on — so there is NO per-window-type
//! branch anywhere else (no `WindowId::Desktop`, no scattered `is_desktop` /
//! `title_h` checks). This mirrors `wlr-layer-shell`: the client declares its
//! layer/role, the compositor honours it.
//!
//! Boundary: this is POLICY RESOLUTION (allowed in windowd's scene-assembly), not
//! rasterization (nexus-gfx) or chrome drawing (the `window` widget). It only
//! decides *what* to compose; *how* stays in nexus-gfx / gpud / the widget.
//!
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: host unit tests below (pure intent × policy → presentation)

use crate::window_scene::WindowRole;
use nexus_display_proto::client_surface as wire;

/// The environment's windowing POLICY — the `⟂` axis (the shell profile the
/// product selects). Policy can only ever TIGHTEN a surface's intent (drop
/// chrome / disable resize), never loosen it: an app cannot force chrome onto a
/// kiosk, and a kiosk cannot be talked into a title bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowingPolicy {
    /// Full desktop windowing: honour the app's declared intent as-is (chrome,
    /// resize, window levels).
    Desktop,
    /// Single-app / kiosk: the app owns the whole screen with NO chrome and NO
    /// resize (a launcher or a single-app OS — the user's explicit requirement:
    /// "eine app als launcher für ein single app os" gets no close/minimize).
    #[allow(dead_code)]
    // declared policy vocabulary (intent ⟂ policy model); product wiring pending
    Kiosk,
    // Tablet / TV profiles land with the shell-profile work; until then a product
    // is either Desktop or Kiosk. `Desktop` is the default.
}

/// The resolved compositing properties for ONE surface — exactly what windowd
/// composes. Derived purely from declared intent `⟂` policy; carries no window
/// identity. windowd reads these instead of matching on a fixed window kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WindowPresentation {
    /// Z-BAND role: the desktop base (shell/greeter, composited at the bottom)
    /// vs. a floating window. Derived from the declared `level`.
    pub role: WindowRole,
    /// Whether the surface covers the whole display (the desktop base, or a
    /// fullscreen-mode window). Such a surface is composed edge-to-edge, no
    /// rounded corners / shadow.
    pub full_screen: bool,
    /// Whether the user may resize it: freeform intent, and only under a policy
    /// that permits it (never a kiosk, never a full-screen/desktop surface).
    pub resizable: bool,
    /// OVERLAY surfaces dock to the bottom display edge (RFC-0075 Phase 2:
    /// the OSK band) — full display width, WM-owned height, above all
    /// floating windows, never focused.
    pub docked_bottom: bool,
}

impl WindowPresentation {
    /// Resolve the declared intent (`style`/`level`/`mode`/`resizable`, as carried
    /// on `OP_SURFACE_INTENT`) against the environment `policy` into the concrete
    /// compositing properties. The ONE SSOT — no other windowd code re-derives
    /// "is this the desktop / does it have chrome".
    #[must_use]
    pub fn resolve(
        style: u8,
        level: u8,
        mode: u8,
        resizable: bool,
        policy: WindowingPolicy,
    ) -> Self {
        let is_desktop = level == wire::WIN_LEVEL_DESKTOP;
        let is_overlay = level == wire::WIN_LEVEL_OVERLAY;
        let is_fullscreen = mode == wire::WIN_MODE_FULLSCREEN;
        // The desktop base is inherently full-screen; a fullscreen-mode window
        // covers the display too.
        let full_screen = is_desktop || is_fullscreen;

        // Z-band from the declared level (wlr-layer-shell style): desktop → base
        // band, everything else → the floating window band. (OVERLAY bands above
        // — a follow-up when the overlay role exists; today it floats.)
        let role = if is_desktop {
            WindowRole::Desktop
        } else if is_overlay {
            WindowRole::Overlay
        } else {
            WindowRole::Window
        };

        // Chrome is the app's (TASK-0337, one window path): the window kit draws the bar
        // and the controls inside the surface for every style; windowd composes no title
        // bar — `style` names what the app does, not what the compositor adds.
        let _ = style;

        // Resize = intent ⟂ policy. Only a freeform, non-fullscreen, non-desktop
        // surface under a resize-permitting policy is user-resizable.
        let resizable =
            resizable && !full_screen && !is_overlay && !matches!(policy, WindowingPolicy::Kiosk);

        Self { role, full_screen, resizable, docked_bottom: is_overlay }
    }
}

/// The shell status bar the compositor reserves. The DSL shell DRAWS this
/// height (`desktop-shell` `.height(36)`); windowd overlays it above every
/// window and refuses presses in that strip for app windows. It lives HERE,
/// with the decision that consumes it, so the rule is host-testable.
pub const SHELL_TOPBAR_H: u32 = 36;

/// Where a surface sits relative to the shell status bar.
///
/// This is a MOBILE status-bar model, not a desktop title bar: the bar is
/// always on top and always usable, in every app, including fullscreen.
/// Two different answers follow from that, and conflating them is the bug
/// this type exists to prevent:
///
/// - a **floating** window must not go under the bar at all — it is clamped
///   below it (`frame_min_y`);
/// - a **fullscreen** window DOES stretch under it, so its glass reaches y=0
///   and the translucent bar sits on the app's own surface — but its content
///   is pushed down (`content_top_inset`) so the status icons never cover the
///   app's controls.
///
/// A window with WM CHROME is the third case: windowd draws its title bar, and
/// that bar must stay clickable, so a chromed window is placed below the bar
/// rather than inset. `input.rs` refuses presses above `SHELL_TOPBAR_H` for
/// app windows, so anything left up there is dead pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BarGeometry {
    /// Lowest y the window frame may occupy.
    pub frame_min_y: i32,
    /// Rows of the surface the app must keep clear at the top.
    pub content_top_inset: u32,
}

/// Resolve [`BarGeometry`] for one surface.
///
/// `maximized` is the WM's own `is_fullscreen` flag and is NOT redundant with
/// `p.full_screen`: the "□" button and the top-edge snap go through
/// `toggle_fullscreen`, which never touches `wm_mode`, so a maximized window
/// whose declared intent is `freeform` still reports `full_screen == false`.
#[must_use]
pub fn bar_geometry(p: &WindowPresentation, maximized: bool) -> BarGeometry {
    // Only ordinary app windows yield to the bar. The shell IS the bar
    // (`level: desktop`) and the OSK is docked to the bottom edge.
    let bar = if matches!(p.role, WindowRole::Window) { SHELL_TOPBAR_H } else { 0 };
    if p.full_screen || maximized {
        BarGeometry { frame_min_y: 0, content_top_inset: bar }
    } else {
        BarGeometry { frame_min_y: bar as i32, content_top_inset: 0 }
    }
}

/// Where a floating window's frame may sit, given the work area.
///
/// A new window inherits its slot's CASCADE origin — picked so several windows
/// never stack pixel-exactly, and picked before anyone knows how big the window
/// will be. Once a window can ask the compositor for a real default frame
/// (three quarters of the display), that origin puts a large frame partly off
/// screen: the file manager's 960-wide window at cascade x=300 lost its whole
/// properties pane past the right edge. Clamping keeps the cascade useful
/// without letting it push content out of view.
///
/// A frame larger than the work area pins to the origin (`saturating_sub` ⇒ 0),
/// which is the only sensible answer when nothing fits.
/// `min_y` is the status-bar floor from [`bar_geometry`] — a floating window
/// never starts under the bar.
#[must_use]
pub fn clamp_frame_origin(
    (x, y): (i32, i32),
    (w, h): (u32, u32),
    (area_w, area_h): (u32, u32),
    min_y: i32,
) -> (i32, i32) {
    let max_x = i64::from(area_w.saturating_sub(w)).min(i64::from(i32::MAX)) as i32;
    let max_y = i64::from(area_h.saturating_sub(h)).min(i64::from(i32::MAX)) as i32;
    // `.max(min_y)` is not defensive noise: `i32::clamp` PANICS when min > max,
    // and a frame taller than `area_h - min_y` produces exactly that. A panic
    // here kills the compositor — a black screen with no way back.
    (x.clamp(0, max_x), y.clamp(min_y, max_y.max(min_y)))
}

/// One cascade step from a window to the next: down and to the right.
const CASCADE_STEP: (i32, i32) = (64, 56);

/// Where the `index`-th window slot's NEW frame of `frame` starts on `area` (RFC-0114 §7: the
/// windows are as many as memory allows, so the cascade cannot end after a fixed count).
///
/// The room the frame leaves — every origin that keeps it on the area, below the bar — holds a
/// RUN of windows stepping down-right, centred in the room; the next run starts half a step
/// further right, wrapping inside the room's width. So windows of one size never start at the
/// same point while the room's width allows, none leaves the area, and a frame as large as the
/// area pins to its corner (there is no room to step). Before, the cascade stepped from a fixed
/// origin and [`clamp_frame_origin`] slid every large frame past the second into the same corner.
#[must_use]
pub fn cascade_origin(index: usize, frame: (u32, u32), area: (u32, u32), min_y: i32) -> (i32, i32) {
    let hi = clamp_frame_origin((i32::MAX, i32::MAX), frame, area, min_y);
    let room = (hi.0, hi.1 - min_y);
    let (sx, sy) = CASCADE_STEP;
    // Windows on one diagonal before the frame would leave the room (at least one).
    let run = 1 + (room.0 / sx).min(room.1 / sy);
    let start = ((room.0 - (run - 1) * sx) / 2, min_y + (room.1 - (run - 1) * sy) / 2);
    let k = (index % run as usize) as i32;
    // Half a step right per run, inside the room's width (any index: reduced before the step).
    let width = room.0 as u64 + 1;
    let shift = ((index / run as usize) as u64 % width) * (sx / 2) as u64 % width;
    let x = (i64::from(start.0) + i64::from(k * sx) + shift as i64) % (i64::from(room.0) + 1);
    (x as i32, start.1 + k * sy)
}

#[cfg(test)]
mod bar_tests {
    use super::*;

    fn resolve(style: u8, level: u8, mode: u8) -> WindowPresentation {
        WindowPresentation::resolve(style, level, mode, true, WindowingPolicy::Desktop)
    }

    /// The whole contract as one table. Every row is a surface that ships.
    #[test]
    fn the_status_bar_contract() {
        let bar = SHELL_TOPBAR_H;
        let cases: &[(&str, WindowPresentation, bool, i32, u32)] = &[
            // the shell and the greeter ARE the bar — never inset, never moved
            (
                "desktop-shell",
                resolve(wire::WIN_STYLE_PLAIN, wire::WIN_LEVEL_DESKTOP, wire::WIN_MODE_AUTO),
                false,
                0,
                0,
            ),
            // the OSK docks to the bottom edge
            (
                "ime-ui osk",
                resolve(wire::WIN_STYLE_PLAIN, wire::WIN_LEVEL_OVERLAY, wire::WIN_MODE_AUTO),
                false,
                0,
                0,
            ),
            // a chromeless fullscreen app: glass to y=0, content pushed down
            (
                "settings",
                resolve(wire::WIN_STYLE_PLAIN, wire::WIN_LEVEL_NORMAL, wire::WIN_MODE_FULLSCREEN),
                false,
                0,
                bar,
            ),
            // floating: below the bar, no inset
            (
                "stash floating",
                resolve(wire::WIN_STYLE_PLAIN, wire::WIN_LEVEL_NORMAL, wire::WIN_MODE_FREEFORM),
                false,
                bar as i32,
                0,
            ),
            // …and the same window after "□" — `maximized`, not `full_screen`
            (
                "stash maximized",
                resolve(wire::WIN_STYLE_PLAIN, wire::WIN_LEVEL_NORMAL, wire::WIN_MODE_FREEFORM),
                true,
                0,
                bar,
            ),
            // a `titlebar` intent presents like `plain` (TASK-0337: the app draws its
            // bar inside the surface): floating below the bar, maximized inset under it
            (
                "chat floating",
                resolve(wire::WIN_STYLE_TITLEBAR, wire::WIN_LEVEL_NORMAL, wire::WIN_MODE_AUTO),
                false,
                bar as i32,
                0,
            ),
            (
                "chat maximized",
                resolve(wire::WIN_STYLE_TITLEBAR, wire::WIN_LEVEL_NORMAL, wire::WIN_MODE_AUTO),
                true,
                0,
                bar,
            ),
        ];
        for (name, p, maximized, min_y, inset) in cases {
            let g = bar_geometry(p, *maximized);
            assert_eq!(g.frame_min_y, *min_y, "{name}: frame_min_y");
            assert_eq!(g.content_top_inset, *inset, "{name}: content_top_inset");
        }
    }

    /// A surface is EITHER moved below the bar OR inset under it — never both
    /// (that would reserve the bar's height twice) and never neither for an
    /// ordinary app window (that is the bug: 36 dead, unclickable pixels).
    #[test]
    fn an_app_window_reserves_the_bar_exactly_once() {
        for mode in [wire::WIN_MODE_AUTO, wire::WIN_MODE_FREEFORM, wire::WIN_MODE_FULLSCREEN] {
            for style in [wire::WIN_STYLE_PLAIN, wire::WIN_STYLE_TITLEBAR] {
                for maximized in [false, true] {
                    let p = resolve(style, wire::WIN_LEVEL_NORMAL, mode);
                    let g = bar_geometry(&p, maximized);
                    let reserved = g.frame_min_y as u32 + g.content_top_inset;
                    assert_eq!(
                        reserved, SHELL_TOPBAR_H,
                        "style={style} mode={mode} maximized={maximized}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod frame_tests {
    use super::{cascade_origin, clamp_frame_origin};

    /// The status-bar floor every case below is measured against.
    const BAR: i32 = super::SHELL_TOPBAR_H as i32;

    /// The visible lane presses the second 900x580 window's picker (`images_first_picture`).
    #[test]
    fn the_second_window_of_the_images_size_starts_where_the_lane_presses() {
        assert_eq!(cascade_origin(1, (900, 580), (1280, 744), 36), (190, 100));
    }

    #[test]
    fn a_frame_that_fits_keeps_its_cascade_origin() {
        assert_eq!(clamp_frame_origin((300, 140), (400, 300), (1280, 760), BAR), (300, 140));
    }

    /// The status-bar contract for FLOATING windows: never under the bar.
    #[test]
    fn a_floating_frame_never_starts_under_the_status_bar() {
        assert_eq!(clamp_frame_origin((300, 0), (400, 300), (1280, 760), BAR).1, BAR);
        assert_eq!(clamp_frame_origin((300, 12), (400, 300), (1280, 760), BAR).1, BAR);
        assert_eq!(clamp_frame_origin((300, 40), (400, 300), (1280, 760), BAR).1, 40);
    }

    /// `i32::clamp` panics when min > max, and a frame taller than the area
    /// below the bar produces exactly that. A panic in windowd is a black
    /// screen, so this case is asserted rather than assumed.
    #[test]
    fn an_oversized_frame_pins_to_the_bar_without_panicking() {
        assert_eq!(clamp_frame_origin((300, 140), (1600, 900), (1280, 760), BAR), (0, BAR));
    }

    /// The defect. The cascade steps 64px per slot (300, 364, 428, …), so the
    /// FIRST window's 960-wide default frame just fits a 1280 display (300+960
    /// = 1260) and the SECOND one hangs 44px off the right edge — which is how
    /// the file manager lost the right side of its window on the second launch.
    /// The clamp slides it back to 320 instead of letting it run off.
    #[test]
    fn a_cascaded_wide_frame_slides_back_onto_the_display() {
        assert_eq!(clamp_frame_origin((300, 140), (960, 570), (1280, 760), BAR), (300, 140));
        assert_eq!(clamp_frame_origin((364, 196), (960, 570), (1280, 760), BAR), (320, 190));
    }

    /// RFC-0114 §7: twelve windows of the default size (three quarters of the display), each
    /// on the area and below the bar, no two at one point — the slot cascade used to slide
    /// every one past the second into the same corner.
    #[test]
    fn twelve_large_windows_cascade_apart_on_the_area() {
        let (frame, area) = ((960, 570), (1280, 760));
        let origins: Vec<(i32, i32)> =
            (0..12).map(|i| cascade_origin(i, frame, area, BAR)).collect();
        for (i, &(x, y)) in origins.iter().enumerate() {
            assert_eq!(
                clamp_frame_origin((x, y), frame, area, BAR),
                (x, y),
                "window {i} on the area"
            );
            assert!(!origins[..i].contains(&(x, y)), "window {i} at a taken point");
        }
        // A run steps down-right: the second window is one step from the first.
        assert_eq!((origins[1].0 - origins[0].0, origins[1].1 - origins[0].1), (64, 56));
    }

    /// Small frames run longer before they wrap; any index stays on the area.
    #[test]
    fn any_window_of_any_size_stays_on_the_area() {
        for frame in [(200, 150), (400, 300), (960, 570), (1280, 728), (1600, 900)] {
            for i in [0usize, 1, 7, 63, 4096, usize::MAX] {
                let o = cascade_origin(i, frame, (1280, 760), BAR);
                assert_eq!(clamp_frame_origin(o, frame, (1280, 760), BAR), o, "{frame:?} #{i}");
            }
        }
    }

    /// A frame as large as the area has no room to step: every window starts at the corner.
    #[test]
    fn a_frame_filling_the_area_pins_to_the_corner() {
        assert_eq!(cascade_origin(0, (1280, 728), (1280, 760), BAR), (0, BAR));
        assert_eq!(cascade_origin(5, (1600, 900), (1280, 760), BAR), (0, BAR));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_level_resolves_to_the_base_band_chromeless_fullscreen() {
        // The shell/greeter declare `Window { style: plain, level: desktop }` —
        // the desktop LEVEL alone implies full-screen (mode stays `auto`;
        // `mode: fullscreen` is a floating-window intent, e.g. a kiosk app).
        let p = WindowPresentation::resolve(
            wire::WIN_STYLE_PLAIN,
            wire::WIN_LEVEL_DESKTOP,
            wire::WIN_MODE_AUTO,
            false,
            WindowingPolicy::Desktop,
        );
        assert_eq!(p.role, WindowRole::Desktop);
        assert!(p.full_screen);
        assert!(!p.resizable);
        // Declaring BOTH (legacy pages did) resolves identically — the combo
        // stays valid, just redundant.
        let both = WindowPresentation::resolve(
            wire::WIN_STYLE_PLAIN,
            wire::WIN_LEVEL_DESKTOP,
            wire::WIN_MODE_FULLSCREEN,
            false,
            WindowingPolicy::Desktop,
        );
        assert_eq!(both, p);
    }

    #[test]
    fn normal_titlebar_window_floats_with_chrome_and_resize() {
        // The counter declares `Window { style: titlebar, level: normal }`.
        let p = WindowPresentation::resolve(
            wire::WIN_STYLE_TITLEBAR,
            wire::WIN_LEVEL_NORMAL,
            wire::WIN_MODE_AUTO,
            true,
            WindowingPolicy::Desktop,
        );
        assert_eq!(p.role, WindowRole::Window);
        assert!(!p.full_screen);
        assert!(p.resizable);
    }

    #[test]
    fn plain_style_drops_chrome_but_still_floats() {
        let p = WindowPresentation::resolve(
            wire::WIN_STYLE_PLAIN,
            wire::WIN_LEVEL_NORMAL,
            wire::WIN_MODE_AUTO,
            true,
            WindowingPolicy::Desktop,
        );
        assert_eq!(p.role, WindowRole::Window);
        assert!(!p.full_screen);
    }

    #[test]
    fn fullscreen_mode_covers_display_and_drops_chrome_and_resize() {
        let p = WindowPresentation::resolve(
            wire::WIN_STYLE_TITLEBAR,
            wire::WIN_LEVEL_NORMAL,
            wire::WIN_MODE_FULLSCREEN,
            true,
            WindowingPolicy::Desktop,
        );
        assert!(p.full_screen);
        assert!(!p.resizable, "a fullscreen window is not user-resizable");
        assert_eq!(p.role, WindowRole::Window, "fullscreen is a MODE, not the desktop LEVEL");
    }

    #[test]
    fn kiosk_policy_forces_chromeless_and_non_resizable_regardless_of_intent() {
        // A single-app-OS launcher: even a titlebar/normal/resizable intent gets
        // NO window controls and NO resize under kiosk (intent ⟂ policy: policy
        // can only tighten).
        let p = WindowPresentation::resolve(
            wire::WIN_STYLE_TITLEBAR,
            wire::WIN_LEVEL_NORMAL,
            wire::WIN_MODE_AUTO,
            true,
            WindowingPolicy::Kiosk,
        );
        assert!(!p.resizable, "kiosk = no resize");
        assert_eq!(p.role, WindowRole::Window);
    }

    /// TASK-0337: windowd composes NO chrome for any style — a `titlebar` intent presents
    /// exactly like a `plain` one (the window kit draws the bar inside the surface).
    #[test]
    fn test_reject_a_title_bar_from_windowd() {
        let titled = WindowPresentation::resolve(
            wire::WIN_STYLE_TITLEBAR,
            wire::WIN_LEVEL_NORMAL,
            wire::WIN_MODE_AUTO,
            true,
            WindowingPolicy::Desktop,
        );
        let plain = WindowPresentation::resolve(
            wire::WIN_STYLE_PLAIN,
            wire::WIN_LEVEL_NORMAL,
            wire::WIN_MODE_AUTO,
            true,
            WindowingPolicy::Desktop,
        );
        assert_eq!(titled, plain);
        assert_eq!(bar_geometry(&titled, false), bar_geometry(&plain, false));
        assert_eq!(bar_geometry(&titled, true), bar_geometry(&plain, true));
    }
}

// `ShellWindow` only exists in the OS build; the POLICY above is host-tested
// either way (`frame_tests`), which is the half worth proving.
#[cfg(all(feature = "os-lite", nexus_env = "os", target_os = "none"))]
impl crate::compositor::shell_window::ShellWindow {
    /// `set_frame` at the window's CURRENT origin, slid back onto `area` by
    /// [`clamp_frame_origin`]. Lives here, with the placement policy, rather
    /// than in the legacy `shell_window` module that is being retired.
    pub(crate) fn set_frame_clamped(&mut self, w: u32, h: u32, area: (u32, u32), min_y: i32) {
        let (x, y) = clamp_frame_origin((self.x, self.y), (w, h), area, min_y);
        self.set_frame(x, y, w, h);
    }
}

/// The model of TASK-0351 P1's culling on the lane's desktop (`compositor/runtime/occlusion.rs`
/// applies the same two halves — `nexus_gfx::frame::occlude::cross` and `covered` — to the live
/// windows): twelve windows of the default size cascaded on the 1280×800 display, the twelfth
/// filling the work area. The compositor module is OS-only; the rule is pinned here on the host.
#[cfg(test)]
mod culling_model {
    use nexus_gfx::frame::occlude::{covered, cross, Px};

    use super::{cascade_origin, SHELL_TOPBAR_H};
    use crate::zones::{zone_frame, Zone};

    const BAR: i32 = SHELL_TOPBAR_H as i32;
    const RADIUS: u32 = 12;
    /// The body's shadow: its blur and its offset (`compositor/runtime/mod.rs`: 18, 5).
    const SHADOW_PAD: u32 = 18 + 5;
    const DISPLAY: (u32, u32) = (1280, 800);
    const AREA: (u32, u32) = (1280, 760);

    /// The body with its shadow, on the display.
    fn extent((x, y): (i32, i32), (w, h): (u32, u32)) -> Px {
        let (x, y) = (x.max(0) as u32, y.max(0) as u32);
        let x0 = x.saturating_sub(SHADOW_PAD);
        let y0 = y.saturating_sub(SHADOW_PAD);
        let x1 = (x + w + SHADOW_PAD).min(DISPLAY.0);
        let y1 = (y + h + SHADOW_PAD).min(DISPLAY.1);
        (x0, y0, x1 - x0, y1 - y0)
    }

    /// Front to back: how many of `bodies` (topmost first, as `(origin, size)`) are left out.
    fn culled(bodies: &[((i32, i32), (u32, u32))]) -> usize {
        let mut occluders: Vec<Px> = Vec::new();
        let mut n = 0;
        for &(o, s) in bodies {
            if covered(extent(o, s), &occluders) {
                n += 1;
                continue;
            }
            occluders
                .extend(cross((o.0 as u32, o.1 as u32, s.0, s.1), RADIUS).into_iter().flatten());
        }
        n
    }

    #[test]
    fn twelve_cascaded_windows_hide_none_of_each_other() {
        let frame = (960, 570);
        let bodies: Vec<_> =
            (0..12).rev().map(|i| (cascade_origin(i, frame, AREA, BAR), frame)).collect();
        assert_eq!(culled(&bodies), 0, "every cascaded window shows a strip of itself");
    }

    #[test]
    fn a_filled_window_leaves_the_cascade_s_middle_row_out() {
        let frame = (960, 570);
        let (fx, fy, fw, fh) = zone_frame(Zone::Fill, DISPLAY.0, AREA.1, BAR, 0);
        let mut bodies = vec![((fx, fy), (fw, fh))];
        bodies.extend((0..11).rev().map(|i| (cascade_origin(i, frame, AREA, BAR), frame)));
        let n = culled(&bodies);
        // The cascade runs three rows deep. The top row's shadow reaches into the top bar and the
        // bottom row's into the dock strip — neither is under the filled body, so both rows stay
        // drawn; the middle row (indices 1, 4, 7, 10) lies wholly under it and costs nothing.
        assert_eq!(n, 4, "the cascade's middle row under the filled window costs nothing");
    }

    #[test]
    fn test_reject_culling_a_window_that_peeks_out() {
        // A window one pixel wider than the cover above it shows a column: drawn.
        let cover = ((100, 100), (800, 600));
        let peek = ((99, 100), (800, 600));
        assert_eq!(culled(&[cover, peek]), 0);
        // Inside the cover's cross: left out.
        assert_eq!(culled(&[cover, ((200, 200), (400, 300))]), 1);
    }
}
