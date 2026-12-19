// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host tests of the motion token vocabulary (`motion.rs`): names and ids round-trip and stay
//! dense, every entrance starts and rests where the design draws it, the curves at named times,
//! the shake's keyframes. Split out of `motion.rs` (structure ratchet).

use super::*;

#[test]
fn names_round_trip() {
    for t in MotionToken::ALL {
        assert_eq!(MotionToken::from_name(t.name()), Some(t));
        assert_eq!(MotionToken::from_id(t.id()), Some(t));
    }
    assert_eq!(MotionToken::from_name("nope"), None);
}

#[test]
fn ids_are_stable_and_dense() {
    // Append-only contract: ids are the array index.
    for (i, t) in MotionToken::ALL.into_iter().enumerate() {
        assert_eq!(t.id() as usize, i);
    }
}

/// TASK-0354 P10 (design artifacts: CHK-8, RAD-6, M64): `pop` fades a part in while it grows
/// from 0.60 on the icon spring in `quick` — its overshoot included.
#[test]
fn pop_starts_at_60_percent_and_follows_the_icon_spring() {
    let pop = MotionToken::Pop;
    assert_eq!(MotionToken::from_name("pop"), Some(pop));
    assert_eq!(pop.id(), 11);
    assert_eq!(pop.category(), MotionCategory::Value);
    assert_eq!(pop.duration(), MotionDurationToken::Quick);
    assert_eq!(
        (pop.primary_prop(), pop.secondary_prop()),
        (AnimProp::Opacity, Some(AnimProp::ScaleX))
    );
    assert_eq!(pop.resting(AnimProp::ScaleX, false), 0.60);
    assert_eq!(pop.resting(AnimProp::ScaleX, true), 1.0);
    assert_eq!(pop.resting(AnimProp::Opacity, false), 0.0);
    let curve = MotionCurveToken::SpringIcon.control_points();
    for t in [0.0f32, 0.1, 0.5, 1.0] {
        let e = pop.easing().ease(t);
        assert!((e - crate::keyframe::cubic_bezier(curve, t)).abs() < 1e-6, "t={t}");
    }
    assert!(pop.easing().ease(0.5) > 1.0, "the icon spring overshoots");
    assert_eq!(pop.easing().ease(1.0), 1.0);
}

/// TASK-0354 P12 (design artifacts: M10, the calendar's month slide): a later value comes in
/// 28 px from the trailing side, an earlier one from the leading side, on the glide in `base`.
#[test]
fn swap_inline_enters_28_px_from_the_side_of_travel() {
    let s = MotionToken::SwapInline;
    assert_eq!((MotionToken::from_name("swapInline"), s.id()), (Some(s), 12));
    assert_eq!(s.category(), MotionCategory::Effect);
    assert_eq!((s.duration(), s.curve()), (MotionDurationToken::Base, MotionCurveToken::Glide));
    assert_eq!(swap_px(0.0, 1), 28.0);
    assert_eq!(swap_px(0.0, -1), -28.0);
    assert_eq!(swap_px(0.0, 0), 28.0, "no direction: from the trailing side");
    assert_eq!(swap_px(1.0, 1), 0.0);
    let glide = MotionCurveToken::Glide.control_points();
    for t in [0.1f32, 0.5] {
        let want = 28.0 * (1.0 - crate::keyframe::cubic_bezier(glide, t));
        assert!((swap_px(t, 1) - want).abs() < 1e-4 && (swap_px(t, -1) + want).abs() < 1e-4);
    }
    assert!(swap_px(0.5, 1) < 3.0, "the glide is most of the way at half time");
}

/// The side entrance (design artifacts: the Control Center's connection list, `translateX(14px)`
/// to rest with the opacity, on the glide curve): a transition in `quick`, from 14 px on the
/// trailing side, without growing — the opposite side of the toast's push.
#[test]
fn slide_inline_enters_14_px_from_the_trailing_side() {
    let s = MotionToken::SlideInline;
    assert_eq!((MotionToken::from_name("slideInline"), s.id()), (Some(s), 15));
    assert_eq!(s.category(), MotionCategory::Transition);
    assert_eq!((s.duration(), s.curve()), (MotionDurationToken::Quick, MotionCurveToken::Glide));
    assert_eq!((s.primary_prop(), s.secondary_prop()), (AnimProp::TranslateX, None));
    assert_eq!(s.resting(AnimProp::TranslateX, false), 14.0);
    assert_eq!(s.resting(AnimProp::TranslateX, true), 0.0);
    assert_eq!(s.resting(AnimProp::ScaleX, false), 1.0, "it slides, it does not grow");
    assert!(PUSH_INLINE_PX < 0.0 && SLIDE_INLINE_PX > 0.0, "the toast's side and the other one");
    assert!(s.easing().ease(0.5) > 0.95, "the glide is most of the way at half time");
}

#[test]
fn fade_is_opacity_value_motion() {
    assert_eq!(MotionToken::Fade.primary_prop(), AnimProp::Opacity);
    assert_eq!(MotionToken::Fade.secondary_prop(), None);
    assert_eq!(MotionToken::FadeScale.secondary_prop(), Some(AnimProp::ScaleX));
}

/// The trap, written down: on every opacity-primary token, a driving value
/// of ZERO rests the node fully TRANSPARENT. `.animate(snappy, value: x)`
/// therefore means "visible while x != 0" — it is not "animate on change".
///
/// This cost a day on the calculator: a `Str` `value:` folded to 0, the
/// display card seeded to opacity 0, and the transform cascaded to every
/// box inside it — a blank card while the store, the layout and the text
/// runs were all provably correct. The sentence was true the whole time
/// and written nowhere.
#[test]
fn a_zero_driving_value_rests_hidden() {
    for token in MotionToken::ALL {
        if token.primary_prop() != AnimProp::Opacity {
            continue;
        }
        assert_eq!(
            token.resting(AnimProp::Opacity, false),
            0.0,
            "{token:?}: an absent value must rest hidden"
        );
        assert_eq!(
            token.resting(AnimProp::Opacity, true),
            1.0,
            "{token:?}: a present value must rest fully drawn"
        );
    }
}

/// The travel tokens rest IN PLACE when present and offset when absent —
/// and SlideDown falls from above, so its offset is the negative one.
#[test]
fn travel_tokens_rest_in_place_when_present() {
    assert_eq!(MotionToken::SlideUp.resting(AnimProp::TranslateY, true), 0.0);
    assert_eq!(MotionToken::SlideUp.resting(AnimProp::TranslateY, false), SLIDE_PX);
    assert_eq!(MotionToken::SlideDown.resting(AnimProp::TranslateY, false), SLIDE_DOWN_PX);
    assert!(SLIDE_DOWN_PX < 0.0, "a drop-down starts above its resting place");
    // The entrances grow in (design artifacts); value tokens rest unscaled.
    assert_eq!(MotionToken::FadeScale.resting(AnimProp::ScaleX, false), FADE_SCALE_FROM);
    assert_eq!(MotionToken::Snappy.resting(AnimProp::ScaleX, false), 1.0);
}

/// TASK-0354 P3: every token follows its design curve exactly — sampled at named times
/// against values an independent solver computed from the artifacts' `cubic-bezier` points
/// (the panels' entrance settles fast; a dialog's spring passes 1 and comes back).
#[test]
fn the_tokens_follow_the_design_curves_at_named_times() {
    let at = |token: MotionToken, t: f32| token.easing().ease(t);
    let close = |a: f32, b: f32| (a - b).abs() < 0.005;
    for (t, want) in [(0.1, 0.4944), (0.25, 0.8256), (0.5, 0.9718), (0.75, 0.9977)] {
        assert!(close(at(MotionToken::SlideDown, t), want), "slideDown at {t}");
        assert!(close(at(MotionToken::SlideUp, t), want), "slideUp at {t}");
    }
    for (t, want) in [(0.1, 0.3781), (0.25, 0.7914), (0.5, 1.0465), (0.75, 1.0279)] {
        assert!(close(at(MotionToken::FadeScale, t), want), "fadeScale at {t}");
        assert!(close(at(MotionToken::PushInline, t), want), "pushInline at {t}");
        assert!(close(at(MotionToken::MenuIn, t), want), "menuIn at {t}");
    }
    for (t, want) in [(0.1, 0.0259), (0.25, 0.2366), (0.5, 0.7756), (0.75, 0.9594)] {
        assert!(close(at(MotionToken::Fade, t), want), "fade at {t}");
    }
    for token in MotionToken::ALL {
        assert!(close(at(token, 0.0), 0.0) && close(at(token, 1.0), 1.0), "{token:?} ends");
    }
}

/// Every entrance of the design artifacts: where it starts and in which theme step it runs.
#[test]
fn every_entrance_starts_where_the_design_draws_it() {
    use AnimProp::{ScaleX, TranslateX, TranslateY};
    let from = |t: MotionToken, p| t.resting(p, false);
    assert_eq!(
        (from(MotionToken::SlideUp, TranslateY), from(MotionToken::SlideUp, ScaleX)),
        (16.0, 0.97)
    );
    assert_eq!(
        (from(MotionToken::SlideDown, TranslateY), from(MotionToken::SlideDown, ScaleX)),
        (-10.0, 0.96)
    );
    assert_eq!(
        (from(MotionToken::FadeScale, TranslateY), from(MotionToken::FadeScale, ScaleX)),
        (10.0, 0.94)
    );
    assert_eq!(
        (from(MotionToken::PushInline, TranslateX), from(MotionToken::PushInline, ScaleX)),
        (-16.0, 0.96)
    );
    assert_eq!(MotionToken::PushInline.primary_prop(), TranslateX);
    // A menu only fades and grows, from 0.92, out of the corner it hangs on.
    assert_eq!(MotionToken::MenuIn.primary_prop(), AnimProp::Opacity);
    assert_eq!(from(MotionToken::MenuIn, ScaleX), 0.92);
    assert_eq!(MotionToken::MenuIn.origin(), MotionOrigin::Anchor);
    assert_eq!(MotionToken::MenuIn.duration(), MotionDurationToken::Quick);
    assert_eq!(MotionToken::MenuIn.curve(), MotionCurveToken::Spring);
    for t in MotionToken::ALL.into_iter().filter(|t| *t != MotionToken::MenuIn) {
        assert_eq!(t.origin(), MotionOrigin::Centre, "{t:?}");
    }
    for t in [
        MotionToken::SlideUp,
        MotionToken::SlideDown,
        MotionToken::FadeScale,
        MotionToken::PushInline,
        MotionToken::MenuIn,
    ] {
        assert_eq!(t.secondary_prop(), Some(ScaleX), "{t:?} grows in while it travels");
        assert_eq!(t.resting(TranslateY, true) + t.resting(TranslateX, true), 0.0);
        assert_eq!(t.resting(ScaleX, true), 1.0);
    }
    assert_eq!(MotionToken::SlideDown.duration(), MotionDurationToken::Quick);
    assert_eq!(MotionToken::SlideUp.duration(), MotionDurationToken::Quick);
    assert_eq!(MotionToken::FadeScale.duration(), MotionDurationToken::Slow);
    assert_eq!(MotionToken::PushInline.duration(), MotionDurationToken::Slow);
}

/// A property the token does not drive rests at ITS identity, never at 0 —
/// a scale must not be seeded to zero by a token that only fades.
#[test]
fn an_undriven_property_rests_at_its_own_identity() {
    assert_eq!(AnimProp::Opacity.identity(), 1.0);
    assert_eq!(AnimProp::ScaleX.identity(), 1.0);
    assert_eq!(AnimProp::TranslateX.identity(), 0.0);
    assert_eq!(MotionToken::Fade.resting(AnimProp::BlurRadius, false), 0.0);
}

/// The shake at its keyframes (every tenth of its 500 ms) and between two of them: eased per
/// interval — halfway through the step from −6 to +6 it is already past the middle.
#[test]
fn the_shake_follows_the_designs_keyframes() {
    let stops = [0.0, -1.0, 3.0, -6.0, 6.0, -6.0, 6.0, -6.0, 3.0, -1.0, 0.0];
    for (k, stop) in stops.iter().enumerate() {
        assert!((shake_px(k as f32 / 10.0) - stop).abs() < 0.01, "stop {k}");
    }
    let mid = shake_px(0.35);
    assert!(mid > 3.0 && mid < 6.0, "eased out of -6 towards +6: {mid}");
    assert_eq!(shake_px(-1.0), 0.0);
    assert_eq!(shake_px(2.0), 0.0);
    assert_eq!(MotionToken::Wiggle.duration(), MotionDurationToken::Slow);
}
