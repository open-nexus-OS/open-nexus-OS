// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A slider is dragged: a press on a control whose bind reads the pointer's place on its track
//! (`View::track_at`) keeps writing the value while the press is held (`View::drag_track`) —
//! by the rule a tap applies, so a drag and a tap at one point agree; past either end the end
//! holds; a press beside the control, or on a control with another bind, drags nothing.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, NoIo, View};
use nexus_layout::LayoutBox;
use nexus_layout_types::{FxPx, LayoutNode};

const PAGE: &str = r#"Store S {
    level: Int = 20,
    lit: Bool = false,
}

Page P {
    Stack {
        Stack {
            Slider { value: $state.level, variant: "thumb" }.label("Level")
        }
        .width(200)
        Toggle { checked: $state.lit }.label("Switch")
        Text($state.level)
    }
}"#;

fn compile(src: &str) -> Vec<u8> {
    let file = nexus_dsl_core::parse_file(src).expect("parses");
    let (model, diags) = nexus_dsl_core::check_file(&file);
    assert!(!nexus_dsl_core::has_errors(&diags), "check: {diags:?}");
    let canonical = nexus_dsl_core::format_file(&file);
    nexus_dsl_core::lower_file(&file, &model, &canonical).expect("lowers").nxir
}

fn layout(view: &View<'_>) -> Vec<LayoutBox> {
    nexus_layout::LayoutEngine::new()
        .layout_with_viewport(
            view.scene(),
            FxPx::new(320),
            Some(FxPx::new(240)),
            &nexus_text_baked::PreparedTexts::of(view.scene()),
        )
        .expect("lays out")
        .boxes
}

fn level(view: &View<'_>) -> i32 {
    fn walk(n: &LayoutNode, out: &mut Option<i32>) {
        match n {
            LayoutNode::Stack(_, _, c) | LayoutNode::Grid(_, _, c) => {
                c.iter().for_each(|ch| walk(ch, out))
            }
            LayoutNode::Text(t, _) => {
                if let Ok(value) = t.content.as_str().parse() {
                    *out = Some(value);
                }
            }
            _ => {}
        }
    }
    let mut out = None;
    walk(view.scene(), &mut out);
    out.expect("the page says its level")
}

/// The slider's track: the box a `Tap` on the slider hits.
fn track(view: &View<'_>, boxes: &[LayoutBox]) -> (i32, i32, i32) {
    let id = (0..200)
        .find_map(|x| view.hover_box_id_scrolled(boxes, "Tap", FxPx::new(x), FxPx::new(14), &[]))
        .expect("a tap lands on the slider");
    let rect = boxes.iter().find(|b| b.node_id == id).expect("its box").rect;
    (rect.x.0, rect.width.0, rect.y.0 + rect.height.0 / 2)
}

#[test]
fn a_held_press_on_a_slider_moves_its_value_with_the_pointer() {
    let nxir = compile(PAGE);
    let (symbols, keys): (Vec<String>, Vec<u32>) = (Vec::new(), Vec::new());
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let (tokens, env) = (nexus_theme_tokens::BaseTokens, FixtureEnv::default());
    let mut view = View::mount(&nxir, &tokens, &env, &locale).expect("mounts");
    let boxes = layout(&view);
    let (x0, width, y) = track(&view, &boxes);
    let start = (FxPx::new(x0 + width / 4), FxPx::new(y));
    assert!(view.track_at(&boxes, start.0, start.1, &[]), "the press is on a track");

    // The pointer at the track's middle: the value is the middle — what a tap there writes.
    let middle = FxPx::new(x0 + (width - 1) / 2);
    let moved = view.drag_track(&tokens, &env, &locale, &boxes, start, middle, &[]);
    assert!(moved.expect("writes").is_some());
    let dragged = level(&view);
    assert!((49..=51).contains(&dragged), "the middle of the track, got {dragged}");
    let boxes = layout(&view);
    let tapped = view.pointer(&tokens, &env, &locale, &mut NoIo, &boxes, "Tap", middle, start.1);
    assert!(tapped.expect("taps").is_some());
    assert_eq!(level(&view), dragged, "a tap and a drag at one point agree");

    // The same place again writes nothing.
    let again = view.drag_track(&tokens, &env, &locale, &boxes, start, middle, &[]);
    assert_eq!(again.expect("no write"), None);

    // Past either end the end holds, however far the pointer goes.
    let far = FxPx::new(x0 + width + 400);
    assert!(view.drag_track(&tokens, &env, &locale, &boxes, start, far, &[]).unwrap().is_some());
    assert_eq!(level(&view), 100);
    let boxes = layout(&view);
    let before = FxPx::new(x0 - 400);
    assert!(view.drag_track(&tokens, &env, &locale, &boxes, start, before, &[]).unwrap().is_some());
    assert_eq!(level(&view), 0);
}

#[test]
fn test_reject_a_drag_beside_the_track_and_on_a_control_with_another_bind() {
    let nxir = compile(PAGE);
    let (symbols, keys): (Vec<String>, Vec<u32>) = (Vec::new(), Vec::new());
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let (tokens, env) = (nexus_theme_tokens::BaseTokens, FixtureEnv::default());
    let mut view = View::mount(&nxir, &tokens, &env, &locale).expect("mounts");
    let boxes = layout(&view);
    let (x0, width, y) = track(&view, &boxes);

    // Beside the slider's 200-pixel cell: nothing to drag, nothing written.
    let beside = (FxPx::new(x0 + width + 60), FxPx::new(y));
    assert!(!view.track_at(&boxes, beside.0, beside.1, &[]));
    let moved = view.drag_track(&tokens, &env, &locale, &boxes, beside, FxPx::new(x0), &[]);
    assert_eq!(moved.expect("no write"), None);
    assert_eq!(level(&view), 20);

    // A toggle's bind flips at a tap; a drag across it writes nothing.
    let toggle = boxes
        .iter()
        .filter(|b| b.rect.y.0 > y + 14)
        .find_map(|b| {
            let (px, py) = (b.rect.x.0 + b.rect.width.0 / 2, b.rect.y.0 + b.rect.height.0 / 2);
            view.hover_box_id_scrolled(&boxes, "Tap", FxPx::new(px), FxPx::new(py), &[])
                .map(|_| (FxPx::new(px), FxPx::new(py)))
        })
        .expect("a tap lands on the toggle");
    assert!(!view.track_at(&boxes, toggle.0, toggle.1, &[]));
    let moved = view.drag_track(&tokens, &env, &locale, &boxes, toggle, FxPx::new(300), &[]);
    assert_eq!(moved.expect("no write"), None);
    assert_eq!(level(&view), 20);
}

#[test]
fn the_slider_names_its_thumb_as_the_part_a_held_press_grows() {
    let nxir = compile(PAGE);
    let (symbols, keys): (Vec<String>, Vec<u32>) = (Vec::new(), Vec::new());
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let (tokens, env) = (nexus_theme_tokens::BaseTokens, FixtureEnv::default());
    let view = View::mount(&nxir, &tokens, &env, &locale).expect("mounts");
    let boxes = layout(&view);
    let (handler, entry) = view
        .handlers()
        .iter()
        .find(|(_, entry)| entry.reads_track())
        .expect("the slider's handler reads its track");
    let thumb = boxes
        .iter()
        .find(|b| b.node_id == handler + entry.press_offset as usize)
        .expect("the part is laid out");
    assert_eq!((thumb.rect.width.0, thumb.rect.height.0), (20, 20), "the 20 px thumb");
    // The toggle's handler reads no track.
    assert_eq!(view.handlers().iter().filter(|(_, entry)| entry.reads_track()).count(), 1);
}
