// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The baked `Image` in the system's look (RFC-0056 amendment 2026-12-20): app icons follow the
//! icon style, folders the folder colour, both tinted by the live accent; `style:` / `folder:`
//! override; the micro is taken at 24 and below; unknown values degrade to the system look.

use nexus_dsl_runtime::registry::{build_widget, Look, Mods, FOLDER_COLOR_FIELD, ICON_STYLE_FIELD};
use nexus_dsl_runtime::store::Value;
use nexus_dsl_runtime::FixtureEnv;
use nexus_layout_types::{LayoutNode, PlaneArt, Rgba8, ShapeKind};
use nexus_theme_tokens::{AccentTokens, DarkTokens, FOLDER_COLORS};

const VIOLET: Rgba8 = Rgba8::new(0x8B, 0x5C, 0xF6, 255);

fn tokens(accent: Rgba8) -> AccentTokens {
    AccentTokens { base: &DarkTokens, accent }
}

fn image(props: &[(&str, Value)], look: &Look, accent: Rgba8) -> LayoutNode {
    let props: Vec<(String, Value)> =
        props.iter().map(|(n, v)| ((*n).to_string(), v.clone())).collect();
    build_widget("Image", &props, &Mods::default(), &tokens(accent), look, Vec::new())
}

fn shape(node: &LayoutNode) -> &ShapeKind {
    match node {
        LayoutNode::Stack(_, visual, _) => &visual.shape,
        other => panic!("an Image is a box, got {other:?}"),
    }
}

fn planes(node: &LayoutNode) -> &PlaneArt {
    match shape(node) {
        ShapeKind::Planes(art) => art,
        other => panic!("plane art expected, got {other:?}"),
    }
}

fn s(v: &str) -> Value {
    Value::Str(v.to_string())
}

fn look(style: &'static str, folder: &'static str) -> Look {
    Look::from_device(&FixtureEnv {
        icon_style: style,
        folder_color: folder,
        ..FixtureEnv::desktop()
    })
}

#[test]
fn the_look_field_ids_are_the_device_fields() {
    let id = |name: &str| {
        nexus_dsl_core::registry::DEVICE_FIELDS
            .iter()
            .position(|(f, _)| *f == name)
            .map(|i| i as u32)
    };
    assert_eq!(id("iconStyle"), Some(ICON_STYLE_FIELD));
    assert_eq!(id("folderColor"), Some(FOLDER_COLOR_FIELD));
    // The value lists are theme-tokens' own.
    let values = |name| nexus_dsl_core::registry::device_field(name).expect("declared");
    assert_eq!(values("iconStyle"), nexus_theme_tokens::ICON_STYLES);
    let folders: Vec<&str> = FOLDER_COLORS.iter().map(|(k, _)| *k).collect();
    assert_eq!(values("folderColor"), folders.as_slice());
    let mut accents = vec!["blue"];
    accents.extend(nexus_theme_tokens::ACCENT_PALETTE.iter().map(|(name, ..)| *name));
    assert_eq!(values("accent"), accents.as_slice());
    assert_eq!(values("material"), ["glass", "solid"]);
}

#[test]
fn image_follows_the_system_icon_style() {
    let chat = [("source", s("chat")), ("size", Value::Int(48))];
    let standard = image(&chat, &Look::STANDARD, VIOLET);
    let tinted = image(&chat, &look("tinted", "teal"), VIOLET);
    assert_eq!(planes(&standard).layers[0].top, Rgba8::new(0xDC, 0xD8, 0xCE, 255));
    // Getönt: the tile runs from the accent mixed with 84 % white to the accent itself.
    assert_eq!(planes(&tinted).layers[0].bottom, VIOLET);
    assert_eq!(planes(&standard).coverage, planes(&tinted).coverage, "one art, two looks");
}

#[test]
fn image_style_prop_overrides_the_system() {
    let dark = [("source", s("images")), ("size", Value::Int(34)), ("style", s("dark"))];
    let node = image(&dark, &look("tinted", "teal"), VIOLET);
    // Dunkel: four layers (the ground is a hole), the rim white at .14.
    assert_eq!(planes(&node).len, 4);
    assert_eq!(planes(&node).layers[1].top, Rgba8::new(255, 255, 255, 36));
}

#[test]
fn unknown_style_degrades_to_the_system_look() {
    let neon = [("source", s("chat")), ("size", Value::Int(48)), ("style", s("neon"))];
    let node = image(&neon, &look("tinted", "teal"), VIOLET);
    assert_eq!(planes(&node).layers[0].bottom, VIOLET, "the system's Getönt, not Standard");
    let system = look("neon", "plaid");
    assert_eq!(system, Look::STANDARD, "unknown device values are the defaults");
}

#[test]
fn image_takes_the_micro_at_22() {
    let micro = image(&[("source", s("chat")), ("size", Value::Int(22))], &Look::STANDARD, VIOLET);
    let master = image(&[("source", s("chat")), ("size", Value::Int(40))], &Look::STANDARD, VIOLET);
    assert_eq!((planes(&micro).w, planes(&master).w), (22, 40));
    // The micro carries no rim: one layer fewer.
    assert_eq!(planes(&micro).len + 1, planes(&master).len);
}

#[test]
fn a_free_standing_icon_and_a_file_icon_stay_sprites() {
    let stash =
        image(&[("source", s("stash")), ("size", Value::Int(48))], &look("dark", "teal"), VIOLET);
    assert!(matches!(shape(&stash), ShapeKind::Raster { w: 48, .. }));
    let pdf =
        image(&[("source", s("mime:pdf")), ("size", Value::Int(24))], &Look::STANDARD, VIOLET);
    assert!(matches!(shape(&pdf), ShapeKind::Raster { .. }));
    let none = image(&[("source", s("no-such-app"))], &Look::STANDARD, VIOLET);
    assert_eq!(*shape(&none), ShapeKind::Rect, "an unknown source keeps its box, paints nothing");
}

#[test]
fn folder_follows_the_system_colour_and_live_accent() {
    let folder = [("source", s("mime:inode-directory")), ("size", Value::Int(48))];
    let amber = image(&folder, &look("default", "amber"), VIOLET);
    let art = planes(&amber);
    assert_eq!((art.w, art.h, art.len), (48, 48, 2));
    assert_eq!(art.layers[0].top, Rgba8::new(0xFC, 0xD6, 0x8A, 255));
    assert_eq!(art.layers[1].top, Rgba8::new(0xF5, 0x9E, 0x0B, 255));
    let accent = image(&folder, &look("default", "accent"), VIOLET);
    assert_eq!(planes(&accent).layers[1].top, VIOLET);
    assert_eq!(planes(&accent).layers[0].top, Rgba8 { a: 127, ..VIOLET }, "the back at half");
}

#[test]
fn folder_prop_overrides() {
    let tile = [
        ("source", s("mime:inode-directory")),
        ("size", Value::Int(44)),
        ("height", Value::Int(34)),
        ("folder", s("rose")),
    ];
    let node = image(&tile, &look("default", "amber"), VIOLET);
    let art = planes(&node);
    assert_eq!((art.w, art.h), (44, 34), "the Settings tile's own box");
    assert_eq!(art.layers[1].top, Rgba8::new(0xEC, 0x48, 0x99, 255));
}

/// The Settings "Ordnerfarbe" tile and a Stash folder are one path: for every colour, the tile's
/// Image (`folder: key`, 44×34) and a Stash folder under `device.folderColor = key` (28 and 48)
/// are plane art baked from `inode-directory`, with identical layer colours.
#[test]
fn settings_folder_tile_and_stash_folder_share_one_path() {
    for (key, _) in FOLDER_COLORS {
        let tile = image(
            &[
                ("source", s("mime:inode-directory")),
                ("size", Value::Int(44)),
                ("height", Value::Int(34)),
                ("folder", s(key)),
            ],
            &Look::STANDARD,
            VIOLET,
        );
        for size in [28, 48] {
            let stash = image(
                &[("source", s("mime:inode-directory")), ("size", Value::Int(size))],
                &look("default", key),
                VIOLET,
            );
            assert_eq!(planes(&tile).used(), planes(&stash).used(), "{key}@{size}");
            assert_eq!(planes(&stash).w, size as u16);
        }
    }
}
