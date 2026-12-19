// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The curated **motion token** vocabulary — the SSOT the DSL
//! `.animate`/`.transition`/`.effect` token argument validates against and the
//! runtime binding resolves to concrete physics. One small, closed catalog
//! (no free-form CSS keyframes, no `--animate-*` vars) per
//! `docs/dev/ui/foundations/animation.md`.
//! OWNERS: @ui @runtime
//! STATUS: In progress (TASK-0062/0075 DSL animation binding)
//! API_STABILITY: Unstable
//!
//! Each token maps to a THEME token pair — a [`MotionDurationToken`] and a
//! [`MotionCurveToken`] (`nexus-theme-tokens`, the motion SSOT) — plus the
//! primary [`AnimProp`] it drives. The theme owns the concrete ms/curve so a
//! reduced-motion theme zeroes durations (drivers treat 0 as "jump to the
//! final frame"); reduced motion is therefore part of every token's contract.

use crate::keyframe::Easing;
use crate::property::AnimProp;
use nexus_theme_tokens::{MotionCurveToken, MotionDurationToken};

/// Which motion category a token expresses by nature (value/transition/effect).
/// The *modifier* (`.animate`/`.transition`/`.effect`) drives actual behavior;
/// this is the token's documented home category (animation.md "Motion
/// categories").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionCategory {
    /// State/value-driven property change (`.animate`).
    Value,
    /// Insert/remove/open/close lifecycle motion (`.transition`).
    Transition,
    /// Bounded attention effect (`.effect`).
    Effect,
}

/// The curated motion tokens (animation.md "Recommended v1 scope"). The `u8`
/// discriminant is the STABLE wire id the runtime stamps into an animation
/// intent and the host resolves back — APPEND-ONLY (never reorder).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MotionToken {
    /// Fast, lightly-overshooting value change (micro-feedback).
    Snappy = 0,
    /// Calm ease-in-out value change.
    Smooth = 1,
    /// Slower, spring-forward value change for hero moments.
    Emphasized = 2,
    /// Opacity cross-fade.
    Fade = 3,
    /// Enter/leave by sliding up into place.
    SlideUp = 4,
    /// Enter/leave by fading while scaling in from 0.92.
    FadeScale = 5,
    /// Bounded left/right attention wiggle.
    Wiggle = 6,
    /// Bounded scale pulse.
    Pulse = 7,
    /// Enter/leave by sliding DOWN into place — the drop-down counterpart of
    /// [`MotionToken::SlideUp`], for a surface anchored BELOW its trigger
    /// (a top-bar panel falls out of the bar; it does not rise into it).
    SlideDown = 8,
    /// Enter from the leading edge: a surface pushed in from the side it is anchored to (the
    /// system toast at the left edge — design artifacts: system toast).
    PushInline = 9,
    /// A menu opens: it fades in while it grows from 0.92, on the spring in the `quick` step,
    /// from the corner it hangs on (design artifacts: menu entrance) — see [`MotionOrigin`].
    MenuIn = 10,
    /// A small part appears or goes: it fades in while it grows from 0.60 on the icon spring in
    /// the `quick` step (design artifacts: a check mark, a radio dot, a PIN dot pop in).
    Pop = 11,
    /// Content swapped in place along the reading axis: on a change of its trigger the node starts
    /// 28 px on the side it travels from, invisible, and glides to rest in the `base` step
    /// (design artifacts: the calendar's month slide — a later month comes from the trailing side).
    SwapInline = 12,
    /// A hero element comes down into place: it fades in from 10 px above on the glide curve in the
    /// `slow` step (design artifacts: the lock screen's clock).
    DropIn = 13,
    /// A hero block rises into place: it fades in from 14 px below while it grows from 0.985, on
    /// the spring in the `slow` step (design artifacts: the lock screen's login).
    RiseIn = 14,
    /// A surface slides in from the trailing side: it fades in from 14 px on the trailing side on
    /// the glide curve in the `quick` step (design artifacts: the Control Center's connection list
    /// over its tiles — a page pushed inside a surface, a side sheet).
    SlideInline = 15,
}

/// The point a token's scale grows from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionOrigin {
    /// The moved surface's own centre.
    Centre,
    /// The corner the surface hangs on: on each axis the edge of the surface nearer its
    /// container's edge (the centre on an axis it is centred on) — a menu under its button
    /// grows out of that button's corner, in either writing direction.
    Anchor,
}

impl MotionToken {
    /// Every token, in id order (checker + docs iterate this).
    pub const ALL: [MotionToken; 16] = [
        MotionToken::Snappy,
        MotionToken::Smooth,
        MotionToken::Emphasized,
        MotionToken::Fade,
        MotionToken::SlideUp,
        MotionToken::FadeScale,
        MotionToken::Wiggle,
        MotionToken::Pulse,
        MotionToken::SlideDown,
        MotionToken::PushInline,
        MotionToken::MenuIn,
        MotionToken::Pop,
        MotionToken::SwapInline,
        MotionToken::DropIn,
        MotionToken::RiseIn,
        MotionToken::SlideInline,
    ];

    /// Canonical `.nx` token name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            MotionToken::Snappy => "snappy",
            MotionToken::Smooth => "smooth",
            MotionToken::Emphasized => "emphasized",
            MotionToken::Fade => "fade",
            MotionToken::SlideUp => "slideUp",
            MotionToken::FadeScale => "fadeScale",
            MotionToken::Wiggle => "wiggle",
            MotionToken::Pulse => "pulse",
            MotionToken::SlideDown => "slideDown",
            MotionToken::PushInline => "pushInline",
            MotionToken::MenuIn => "menuIn",
            MotionToken::Pop => "pop",
            MotionToken::SwapInline => "swapInline",
            MotionToken::DropIn => "dropIn",
            MotionToken::RiseIn => "riseIn",
            MotionToken::SlideInline => "slideInline",
        }
    }

    /// Resolve a token name (checker + runtime emit share this).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    /// The stable wire id (intent stamp).
    #[must_use]
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// Resolve a wire id back to a token (host side of the intent stamp).
    #[must_use]
    pub fn from_id(id: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    /// The token's documented home category.
    #[must_use]
    pub const fn category(self) -> MotionCategory {
        match self {
            MotionToken::Snappy
            | MotionToken::Smooth
            | MotionToken::Emphasized
            | MotionToken::Pop => MotionCategory::Value,
            MotionToken::Fade
            | MotionToken::SlideUp
            | MotionToken::SlideDown
            | MotionToken::FadeScale
            | MotionToken::PushInline
            | MotionToken::MenuIn
            | MotionToken::DropIn
            | MotionToken::RiseIn
            | MotionToken::SlideInline => MotionCategory::Transition,
            MotionToken::Wiggle | MotionToken::Pulse | MotionToken::SwapInline => {
                MotionCategory::Effect
            }
        }
    }

    /// The theme duration step this token eases over (0 ms under a
    /// reduced-motion theme ⇒ the driver jumps to the final frame) — the design
    /// artifacts' timings: the panels and the launcher enter in `quick` (their
    /// 0.28–0.30 s) and so does a menu, a dialog and the system toast in `slow` (0.5 s, a spring).
    #[must_use]
    pub const fn duration(self) -> MotionDurationToken {
        match self {
            MotionToken::Snappy => MotionDurationToken::Swift,
            MotionToken::Pulse
            | MotionToken::Fade
            | MotionToken::SlideUp
            | MotionToken::SlideDown
            | MotionToken::MenuIn
            | MotionToken::Pop
            | MotionToken::SlideInline => MotionDurationToken::Quick,
            MotionToken::Smooth | MotionToken::SwapInline => MotionDurationToken::Base,
            MotionToken::Emphasized
            | MotionToken::FadeScale
            | MotionToken::PushInline
            | MotionToken::DropIn
            | MotionToken::RiseIn
            | MotionToken::Wiggle => MotionDurationToken::Slow,
        }
    }

    /// The theme curve this token follows (the design artifacts' motion: an
    /// entrance springs or settles, a fade is smooth).
    #[must_use]
    pub const fn curve(self) -> MotionCurveToken {
        match self {
            MotionToken::Snappy => MotionCurveToken::SpringSoft,
            MotionToken::Emphasized
            | MotionToken::FadeScale
            | MotionToken::PushInline
            | MotionToken::MenuIn
            | MotionToken::RiseIn => MotionCurveToken::Spring,
            MotionToken::SlideUp | MotionToken::SlideDown => MotionCurveToken::Enter,
            MotionToken::Pop => MotionCurveToken::SpringIcon,
            MotionToken::SwapInline | MotionToken::DropIn | MotionToken::SlideInline => {
                MotionCurveToken::Glide
            }
            MotionToken::Smooth | MotionToken::Fade | MotionToken::Wiggle | MotionToken::Pulse => {
                MotionCurveToken::Smooth
            }
        }
    }

    /// The easing every driver evaluates — the app's keyframe track and the
    /// compositor's motion layers alike: the token's curve, exactly (a spring's
    /// overshoot included); effects oscillate through explicit keyframes, linear
    /// between them.
    #[must_use]
    pub const fn easing(self) -> Easing {
        match self {
            MotionToken::Wiggle | MotionToken::Pulse => Easing::Linear,
            _ => Easing::Curve(self.curve()),
        }
    }

    /// The primary property the token animates.
    #[must_use]
    pub const fn primary_prop(self) -> AnimProp {
        match self {
            MotionToken::SlideUp
            | MotionToken::SlideDown
            | MotionToken::FadeScale
            | MotionToken::DropIn
            | MotionToken::RiseIn => AnimProp::TranslateY,
            MotionToken::Wiggle
            | MotionToken::PushInline
            | MotionToken::SwapInline
            | MotionToken::SlideInline => AnimProp::TranslateX,
            MotionToken::Pulse => AnimProp::ScaleX,
            // snappy/smooth/emphasized/fade/fadeScale drive opacity first.
            _ => AnimProp::Opacity,
        }
    }

    /// The secondary property: every entrance of the design artifacts grows
    /// in a little while it travels (a panel from 0.97/0.96, a dialog from 0.94,
    /// the toast from 0.96).
    #[must_use]
    pub const fn secondary_prop(self) -> Option<AnimProp> {
        match self {
            MotionToken::FadeScale
            | MotionToken::SlideUp
            | MotionToken::SlideDown
            | MotionToken::PushInline
            | MotionToken::MenuIn
            | MotionToken::RiseIn
            | MotionToken::Pop => Some(AnimProp::ScaleX),
            _ => None,
        }
    }

    /// The point the token's scale grows from.
    #[must_use]
    pub const fn origin(self) -> MotionOrigin {
        match self {
            MotionToken::MenuIn => MotionOrigin::Anchor,
            _ => MotionOrigin::Centre,
        }
    }

    /// Where `prop` RESTS under this token for a driving value that is
    /// `present` (non-zero) or absent (zero) — the `.animate(token, value:)`
    /// contract, and the seed a host writes on first sight of the node.
    ///
    /// **`.animate` is a PRESENT/ABSENT binding, not "move when the value
    /// changes".** Read the opacity arm literally: an absent value rests at
    /// `0.0`, so a node carrying an opacity-primary token
    /// (`snappy`/`smooth`/`emphasized`/`fade`/`fadeScale`) and a driving value
    /// of 0 is INVISIBLE, and stays invisible until the value becomes
    /// non-zero. That is the intended semantic — and it is also the one that
    /// blanks a whole card when the `value:` expression cannot be folded to a
    /// number, which is why the folding side must refuse such an expression
    /// rather than pass 0 (see the DSL runtime's `stamp_anim`).
    ///
    /// Lives here, on the token, because both the app-host seed path and the
    /// app conformance tests have to answer this question the same way — the
    /// host copy used to be the only one, inside a RISC-V-only module no host
    /// test could reach.
    #[must_use]
    pub fn resting(self, prop: AnimProp, present: bool) -> f32 {
        match prop {
            AnimProp::Opacity => {
                if present {
                    1.0
                } else {
                    0.0
                }
            }
            // The travel tokens rest IN place (0) when present; absent, they
            // sit on the side they travel FROM — SlideUp and a dialog below,
            // SlideDown above, the toast at the leading edge.
            AnimProp::TranslateY | AnimProp::TranslateX if present => 0.0,
            AnimProp::TranslateY => match self {
                MotionToken::SlideDown => SLIDE_DOWN_PX,
                MotionToken::FadeScale => DIALOG_RISE_PX,
                MotionToken::SlideUp => SLIDE_PX,
                MotionToken::DropIn => DROP_IN_PX,
                MotionToken::RiseIn => RISE_IN_PX,
                _ => 0.0,
            },
            AnimProp::TranslateX => match self {
                MotionToken::PushInline => PUSH_INLINE_PX,
                MotionToken::SlideInline => SLIDE_INLINE_PX,
                _ => 0.0,
            },
            AnimProp::ScaleX | AnimProp::ScaleY if present => 1.0,
            AnimProp::ScaleX | AnimProp::ScaleY => match self {
                MotionToken::FadeScale => FADE_SCALE_FROM,
                MotionToken::SlideUp => SLIDE_UP_SCALE,
                MotionToken::SlideDown | MotionToken::PushInline => SLIDE_DOWN_SCALE,
                MotionToken::MenuIn => MENU_IN_FROM,
                MotionToken::Pop => POP_FROM,
                MotionToken::RiseIn => RISE_IN_FROM,
                _ => 1.0,
            },
            _ => prop.identity(),
        }
    }
}

/// SlideUp travel (px): the offset a slide-in transition starts from.
pub const SLIDE_PX: f32 = 16.0;
/// SlideDown travel (px): a drop-down starts ABOVE its resting place, so the
/// offset is negative — and shorter, because it falls out of a 36px bar rather
/// than rising from the bottom of the screen.
pub const SLIDE_DOWN_PX: f32 = -10.0;
/// A dialog's rise (px): it comes up 10 px while it grows in (design artifacts:
/// overlay entrance).
pub const DIALOG_RISE_PX: f32 = 10.0;
/// The toast's push (px): in from the leading edge.
pub const PUSH_INLINE_PX: f32 = -16.0;
/// `slideInline`'s travel (px): in from 14 px on the trailing side.
pub const SLIDE_INLINE_PX: f32 = 14.0;
/// FadeScale's absent-state scale: a dialog grows in from 0.94.
pub const FADE_SCALE_FROM: f32 = 0.94;
/// SlideUp's absent-state scale (a panel rising into place).
pub const SLIDE_UP_SCALE: f32 = 0.97;
/// SlideDown's and the toast's absent-state scale.
pub const SLIDE_DOWN_SCALE: f32 = 0.96;
/// A menu's absent-state scale: it grows in from 0.92.
pub const MENU_IN_FROM: f32 = 0.92;

/// A part's absent-state scale under `pop`: it grows in from 0.60 (design artifacts: a check
/// mark from .6 — a radio dot's .4 is drawn the same under an opacity near 0 on ≤ 8 px).
pub const POP_FROM: f32 = 0.60;
/// `swapInline`'s travel (px): the content comes in from 28 px on the side it travels from.
pub const SWAP_INLINE_PX: f32 = 28.0;
/// `dropIn`'s travel (px): the lock screen's clock comes down from 10 px above.
pub const DROP_IN_PX: f32 = -10.0;
/// `riseIn`'s travel (px): the lock screen's login rises from 14 px below.
pub const RISE_IN_PX: f32 = 14.0;
/// `riseIn`'s absent-state scale: the login grows in from 0.985.
pub const RISE_IN_FROM: f32 = 0.985;

/// Where `swapInline` holds the node at progress `t` (`0..=1`), in px along the reading axis:
/// from `SWAP_INLINE_PX` on the side of travel (`dir` > 0: a later value, from the trailing side;
/// < 0: an earlier one, from the leading side; 0: from the trailing side — a change without a
/// direction) to rest, on the token's glide. The opacity rises on the same progress.
#[must_use]
pub fn swap_px(t: f32, dir: i32) -> f32 {
    let side = if dir < 0 { -1.0 } else { 1.0 };
    let e = MotionToken::SwapInline.easing().ease(t.clamp(0.0, 1.0));
    side * SWAP_INLINE_PX * (1.0 - e)
}

/// The attention shake of `wiggle` at progress `t` (`0..=1`), in px to the side (design
/// artifacts: the lock field's shake, 500 ms): ten equal steps through −1, +3, −6, +6, −6, +6,
/// −6, +3, −1 back to rest, each step eased on `cubic-bezier(.36, .07, .19, .97)` — as a style
/// sheet eases every keyframe interval, not the whole run.
#[must_use]
pub fn shake_px(t: f32) -> f32 {
    const STOPS: [f32; 11] = [0.0, -1.0, 3.0, -6.0, 6.0, -6.0, 6.0, -6.0, 3.0, -1.0, 0.0];
    let steps = t.clamp(0.0, 1.0) * 10.0;
    let i = (steps as usize).min(9);
    let eased = crate::keyframe::cubic_bezier([0.36, 0.07, 0.19, 0.97], steps - i as f32);
    STOPS[i] + (STOPS[i + 1] - STOPS[i]) * eased
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
