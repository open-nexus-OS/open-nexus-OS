// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! `Image { file }` — a picture from a file (RFC-0123 §5).
//!
//! The builder names the file to the app's picture store and gets a number; the box it
//! builds carries that number (`ShapeKind::Picture`). Nothing is read and nothing is decoded
//! here: the host sees the box in the layout, has the picture decoded beside the frame to
//! the size the box shows, and the painter reads the store. So the node is there at once —
//! with the ground the page gave it (`.bg(...)`, the placeholder) — and becomes the picture
//! when it is decoded. `fit: "cover"` fills the box and cuts the overhang (a thumbnail);
//! the default shows all of the picture, never enlarged. `zoom` is a percentage of that
//! fitted size (100, the default, is fitted); the pan is the runtime's. `size` pins the box
//! square, like the baked icons'; without it the modifiers size it.

use alloc::string::String;

use nexus_layout_types::{FxPx, LayoutNode, Rgba8, ShapeKind};
use nexus_theme_tokens::Tokens;

use super::{plain_stack, value_text, Mods};
use crate::store::Value;

/// The largest square `size` pins.
const MAX_SIZE: i64 = 1024;

pub(super) fn image(props: &[(String, Value)], mods: &Mods, tokens: &dyn Tokens) -> LayoutNode {
    let prop = |name: &str| props.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let file = prop("file").map(value_text).unwrap_or_default();
    let cover = matches!(prop("fit"), Some(Value::Str(fit)) if fit == "cover");
    let zoom = match prop("zoom") {
        Some(Value::Int(z)) => (*z).clamp(0, i64::from(picture_store::place::ZOOM_MAX)) as u16,
        _ => picture_store::ZOOM_FITTED,
    };
    let mut m = mods.clone();
    if let Some(Value::Int(size)) = prop("size") {
        let px = FxPx::new((*size).clamp(8, MAX_SIZE) as i32);
        (m.width, m.height) = (Some(px), Some(px));
    }
    let mut node = plain_stack(&m, tokens, alloc::vec![]);
    // An empty path names no picture: the box keeps its ground and its size.
    let id = if file.is_empty() { 0 } else { picture_store::intern(&file) };
    if let (LayoutNode::Stack(_, visual, _), true) = (&mut node, id != 0) {
        // The painter's shape dispatch runs under a background; without one from the page
        // the box gets the faintest there is — the picture arm reads it as "no ground".
        visual.background.get_or_insert(Rgba8 { r: 0, g: 0, b: 0, a: 1 });
        visual.shape = ShapeKind::Picture { id, cover, zoom };
    }
    node
}
