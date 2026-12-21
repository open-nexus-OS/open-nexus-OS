// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The baked-artwork `Image` (RFC-0056 amendment 2026-12-20): an app icon (`source: "<app id>"`),
//! a file-type icon (`source: "mime:<token>"`) or the folder (`mime:inode-directory`). An app icon
//! of the Rams family and the folder are plane art (`ShapeKind::Planes`), coloured here in the
//! system's look — the icon style and the folder colour from the device env, the tint from the
//! live accent token — unless the node names its own (`style:`, `folder:`). A free-standing app
//! icon and a file-type icon are plain sprites. `size` picks the baked size (the micro at 24 and
//! below), `height` (default `size`) the box's height; unknown values degrade to the system look.

use super::{plain_stack, value_text, Mods};
use crate::store::Value;
use crate::DeviceEnv;
use alloc::string::String;
use nexus_app_icons::{AppIconArt, IconStyle};
use nexus_layout_types::{FxPx, LayoutNode, PlaneArt, Rgba8, ShapeKind};
use nexus_theme_tokens::{ColorToken, Tokens};

/// `device.iconStyle` and `device.folderColor`: their ids in `nexus-dsl-core`'s
/// `DEVICE_FIELDS` (pinned by `tests/baked_image.rs`).
pub const ICON_STYLE_FIELD: u32 = 22;
pub const FOLDER_COLOR_FIELD: u32 = 23;

/// The system's look for baked art: the icon style and the folder colour (an index into
/// `nexus-theme-tokens::FOLDER_COLORS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub icon_style: IconStyle,
    pub folder: u8,
}

impl Look {
    /// The defaults (settingsd's): Standard icons, teal folders.
    pub const STANDARD: Look = Look { icon_style: IconStyle::Default, folder: 0 };

    /// The look the device env names (`device.iconStyle`, `device.folderColor`); unknown names
    /// are the defaults.
    #[must_use]
    pub fn from_device(device: &dyn DeviceEnv) -> Look {
        let field = |id: u32| match device.get(id) {
            Value::Str(s) => s,
            _ => String::new(),
        };
        let icon_style = nexus_theme_tokens::icon_style_index(&field(ICON_STYLE_FIELD))
            .map_or(IconStyle::Default, style_at);
        let folder =
            nexus_theme_tokens::folder_color_index(&field(FOLDER_COLOR_FIELD)).unwrap_or(0);
        Look { icon_style, folder }
    }

    /// The look a widget of `kind` is built with: read from the device for an `Image` (the one
    /// kind that draws in it), the defaults for every other kind — no device read per node.
    #[must_use]
    pub fn for_widget(kind: &str, device: &dyn DeviceEnv) -> Look {
        if kind == "Image" {
            Look::from_device(device)
        } else {
            Look::STANDARD
        }
    }
}

fn style_at(index: u8) -> IconStyle {
    IconStyle::from_name(nexus_theme_tokens::icon_style_name(index))
}

/// The baked `Image`.
pub(super) fn image(props: &[(String, Value)], tokens: &dyn Tokens, look: &Look) -> LayoutNode {
    let prop = |name: &str| props.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let px = |name: &str, default: i32| match prop(name) {
        Some(Value::Int(s)) => (*s).clamp(8, 256) as i32,
        _ => default,
    };
    let source = prop("source").map(value_text).unwrap_or_default();
    let size = px("size", 64);
    let height = px("height", size);
    let style = prop("style")
        .and_then(|v| nexus_theme_tokens::icon_style_index(&value_text(v)))
        .map_or(look.icon_style, style_at);
    let folder = prop("folder")
        .and_then(|v| nexus_theme_tokens::folder_color_index(&value_text(v)))
        .unwrap_or(look.folder);
    let tint = tokens.color(ColorToken::Accent);
    let shape = match source.strip_prefix("mime:") {
        Some(token) if nexus_mime_icons::resolve_stem(token) == nexus_mime_icons::DIRECTORY => {
            nexus_mime_icons::folder_art(size as u32, height as u32).map(|art| {
                let name = nexus_theme_tokens::folder_color(folder).0;
                let (layers, len) = nexus_mime_icons::folder_look(name, tint);
                planes(art.w, art.h, art.coverage, layers, len)
            })
        }
        Some(token) => nexus_mime_icons::sprite_for_source(token, size as u32)
            .map(|s| raster(s.size, s.size, s.rgba)),
        None => nexus_app_icons::art(&source, size as u32).map(|art| match art {
            AppIconArt::Sprite(s) => raster(s.size, s.size, s.rgba),
            AppIconArt::Planes(p) => {
                let (layers, len) = nexus_app_icons::icon_layers(p.roles, style, tint);
                planes(p.size, p.size, p.coverage, layers, len)
            }
        }),
    };
    let mods =
        Mods { width: Some(FxPx::new(size)), height: Some(FxPx::new(height)), ..Mods::default() };
    let mut node = plain_stack(&mods, tokens, alloc::vec![]);
    // Unknown source = a transparent placeholder of the same box (layout stays stable).
    if let (LayoutNode::Stack(_, visual, _), Some(shape)) = (&mut node, shape) {
        // The painter's shape dispatch runs under `background`; the art arms ignore the colour.
        visual.background = Some(Rgba8 { r: 0, g: 0, b: 0, a: 1 });
        visual.shape = shape;
    }
    node
}

fn raster(w: u32, h: u32, rgba: &'static [u8]) -> ShapeKind {
    ShapeKind::Raster { w: w as u16, h: h as u16, rgba }
}

fn planes(
    w: u32,
    h: u32,
    coverage: &'static [u8],
    layers: [nexus_layout_types::PlaneLayerSpec; nexus_layout_types::MAX_PLANE_LAYERS],
    len: u8,
) -> ShapeKind {
    ShapeKind::Planes(alloc::boxed::Box::new(PlaneArt {
        w: w as u16,
        h: h as u16,
        coverage,
        layers,
        len,
    }))
}
