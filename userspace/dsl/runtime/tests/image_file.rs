// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! `Image { file }` (RFC-0123 §5). The node names its file to the app's picture store and
//! carries the store's number with its fit and zoom — nothing is read or decoded by the
//! build, so the frame never waits. `Load` and `Change` reach the image's node BY NAME and
//! the reducer reads `device.pictureWidth`/`pictureHeight`/`pictureActual` at dispatch
//! time; `Error` reaches it when the file is refused. An empty path names no picture.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, NoIo, View};
use nexus_layout::LayoutBox;
use nexus_layout_types::{FxPx, ShapeKind};

const PAGE: &str = r#"Store S {
    path: Str = "/Pictures/lake.jpg",
    zoom: Int = 100,
    w: Int = 0,
    h: Int = 0,
    actual: Int = 0,
    failed: Int = 0,
}

Event E {
    Loaded,
    Refitted,
    Refused,
    ZoomIn,
    Clear,
}

reduce E {
    Loaded => {
        state.w = device.pictureWidth;
        state.h = device.pictureHeight;
        state.actual = device.pictureActual;
    },
    Refitted => state.actual = device.pictureActual,
    Refused => state.failed = 1,
    ZoomIn => state.zoom = state.actual,
    Clear => state.path = "",
}

Page P {
    Stack {
        Image { file: $state.path, zoom: $state.zoom }
            .height(120)
            on Load -> dispatch(Loaded)
            on Change -> dispatch(Refitted)
            on Error -> dispatch(Refused)
        Image { file: "/Pictures/thumb.png", fit: "cover", size: 48 }
        Stack {
            Text("in")
        }
        on Tap -> dispatch(ZoomIn)
        Stack {
            Text("clear")
        }
        on Tap -> dispatch(Clear)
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

/// The picture boxes of a layout: `(box, id, cover, zoom)`.
fn pictures(boxes: &[LayoutBox]) -> Vec<(&LayoutBox, u32, bool, u16)> {
    boxes
        .iter()
        .filter_map(|b| match b.visual.shape {
            ShapeKind::Picture { id, cover, zoom } => Some((b, id, cover, zoom)),
            _ => None,
        })
        .collect()
}

fn env(picture: (i32, i32, i32)) -> FixtureEnv {
    FixtureEnv { picture, ..FixtureEnv::default() }
}

#[test]
fn an_image_names_its_file_and_hears_of_the_picture_by_name() {
    let nxir = compile(PAGE);
    let (symbols, keys): (Vec<String>, Vec<u32>) = (Vec::new(), Vec::new());
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let tokens = nexus_theme_tokens::BaseTokens;
    let mut view = View::mount(&nxir, &tokens, &env((0, 0, 0)), &locale).expect("mounts");
    let boxes = layout(&view);
    let shown = pictures(&boxes);
    assert_eq!(shown.len(), 2, "two images, two picture boxes");
    let (main, id, cover, zoom) = shown[0];
    assert_eq!((cover, zoom), (false, 100));
    assert_eq!(main.rect.height.0, 120, "the modifiers size the box");
    assert_eq!(
        picture_store::with(|t| t.path(id).map(String::from)).as_deref(),
        Some("/Pictures/lake.jpg")
    );
    let (thumb, thumb_id, thumb_cover, _) = shown[1];
    assert_eq!((thumb.rect.width.0, thumb.rect.height.0, thumb_cover), (48, 48, true));
    assert_ne!(thumb_id, id);
    // The same file is the same picture on the next build.
    let node = main.node_id;

    // `Load`: the reducer reads the picture's facts as the host fills them.
    let loaded = env((6000, 4000, 833));
    let d = view.fire_on_box(&tokens, &loaded, &locale, &mut NoIo, node, "Load");
    assert!(d.expect("dispatches").is_some(), "the image declares `on Load`");
    // `Change`: the box was resized, the zoom of one pixel to one moved.
    let refit = env((6000, 4000, 500));
    assert!(view
        .fire_on_box(&tokens, &refit, &locale, &mut NoIo, node, "Change")
        .expect("ok")
        .is_some());
    // The page zooms to it: the next build carries that zoom, the same picture.
    let boxes = layout(&view);
    let tap = view
        .hover_box_id_scrolled(&boxes, "Tap", FxPx::new(10), FxPx::new(175), &[])
        .expect("the zoom control");
    view.fire_on_box(&tokens, &env((0, 0, 0)), &locale, &mut NoIo, tap, "Tap").expect("ok");
    let boxes = layout(&view);
    let (_, again, _, zoom) = pictures(&boxes)[0];
    assert_eq!((again, zoom), (id, 500));
    // The thumbnail declares no handler: nothing is dispatched there.
    let thumb_node = pictures(&boxes)[1].0.node_id;
    assert!(view
        .fire_on_box(&tokens, &loaded, &locale, &mut NoIo, thumb_node, "Load")
        .expect("ok")
        .is_none());
    assert!(view
        .fire_on_box(&tokens, &loaded, &locale, &mut NoIo, node, "Error")
        .expect("ok")
        .is_some());
}

#[test]
fn an_empty_path_names_no_picture_and_keeps_its_box() {
    let nxir = compile(PAGE);
    let (symbols, keys): (Vec<String>, Vec<u32>) = (Vec::new(), Vec::new());
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let tokens = nexus_theme_tokens::BaseTokens;
    let mut view = View::mount(&nxir, &tokens, &env((0, 0, 0)), &locale).expect("mounts");
    let boxes = layout(&view);
    let tall = boxes.iter().filter(|b| b.rect.height.0 == 120).count();
    let clear = view
        .hover_box_id_scrolled(&boxes, "Tap", FxPx::new(10), FxPx::new(195), &[])
        .expect("the clear control");
    view.fire_on_box(&tokens, &env((0, 0, 0)), &locale, &mut NoIo, clear, "Tap").expect("ok");
    let boxes = layout(&view);
    assert_eq!(pictures(&boxes).len(), 1, "only the thumbnail is a picture now");
    assert_eq!(boxes.iter().filter(|b| b.rect.height.0 == 120).count(), tall, "the box stays");
}

/// A file row's icon: the picture's thumbnail when the entry is a picture, the baked type
/// icon — the same square — when its path is empty.
#[test]
fn an_empty_path_beside_a_source_shows_the_baked_icon() {
    let page = r#"Store S { path: Str = "", }
Event E { Pick, }
reduce E { Pick => state.path = "/Bilder/a.png", }
Page P {
    Stack {
        Image { source: "mime:image-png", file: $state.path, fit: "cover", size: 48 }
            .rounded(sm)
        Stack {
            Text("pick")
        }
        on Tap -> dispatch(Pick)
    }
}"#;
    let nxir = compile(page);
    let (symbols, keys): (Vec<String>, Vec<u32>) = (Vec::new(), Vec::new());
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let tokens = nexus_theme_tokens::BaseTokens;
    let mut view = View::mount(&nxir, &tokens, &env((0, 0, 0)), &locale).expect("mounts");
    let boxes = layout(&view);
    assert!(pictures(&boxes).is_empty(), "no path: the baked icon");
    let icon = boxes
        .iter()
        .find(|b| matches!(b.visual.shape, ShapeKind::Raster { .. }))
        .expect("the type icon's raster");
    assert_eq!((icon.rect.width.0, icon.rect.height.0), (48, 48));
    let pick = view
        .hover_box_id_scrolled(&boxes, "Tap", FxPx::new(10), FxPx::new(55), &[])
        .expect("the pick control");
    view.fire_on_box(&tokens, &env((0, 0, 0)), &locale, &mut NoIo, pick, "Tap").expect("ok");
    let boxes = layout(&view);
    let shown = pictures(&boxes);
    assert_eq!(shown.len(), 1, "a path: the picture, in the icon's place");
    let (thumb, _, cover, _) = shown[0];
    assert_eq!((thumb.rect.width.0, thumb.rect.height.0, cover), (48, 48, true));
    assert!(!boxes.iter().any(|b| matches!(b.visual.shape, ShapeKind::Raster { .. })));
}
