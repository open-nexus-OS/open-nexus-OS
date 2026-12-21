// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The app-icon bake's document operations (RFC-0056 amendment 2026-12-20): one `data-layer`
//! group kept, every paint mapped — and `data-layer` never paint input.

use nexus_svg::{
    layer_tags, map_paints, parse_svg, rasterize_document_at, retain_layer, Color, Paint,
    PaintSlot, PaintView,
};

const ICON: &str = r##"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg">
  <defs><linearGradient id="bg" x1="8" y1="0" x2="8" y2="16" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#DCD8CE"/><stop offset="1" stop-color="#C9C4B8"/></linearGradient></defs>
  <g data-layer="background"><rect width="16" height="16" fill="url(#bg)"/></g>
  <g data-layer="symbol"><rect x="4" y="4" width="8" height="8" fill="#1C1B19"/></g>
</svg>"##;

/// Premultiplied BGRA pixel at (x, y) of a 16×16 render.
fn px(buf: &[u8], x: usize, y: usize) -> [u8; 4] {
    let o = (y * 16 + x) * 4;
    [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]
}

#[test]
fn a_layer_filter_renders_only_that_layer() {
    let mut doc = parse_svg(ICON).expect("parses");
    assert_eq!(layer_tags(&doc), ["background", "symbol"]);
    assert!(retain_layer(&mut doc, "symbol"));
    let out = rasterize_document_at(&doc, 16, 16).expect("renders");
    assert_eq!(px(&out.buffer, 1, 1)[3], 0, "the background is gone");
    assert_eq!(px(&out.buffer, 8, 8), [0x19, 0x1B, 0x1C, 255], "the symbol stays");
    let mut none = parse_svg(ICON).expect("parses");
    assert!(!retain_layer(&mut none, "shadow"), "an absent layer is reported");
}

#[test]
fn a_paint_map_recolours_and_skips() {
    let mut doc = parse_svg(ICON).expect("parses");
    let mut seen = Vec::new();
    map_paints(&mut doc, &mut |slot, view| {
        seen.push(slot);
        match view {
            // The tile's gradient → pure red; the ink → skipped.
            PaintView::Gradient(stops) => {
                assert_eq!(stops.len(), 2);
                Paint::Color(Color { r: 255, g: 0, b: 0, a: 255 })
            }
            PaintView::Solid(c) => {
                assert_eq!((c.r, c.g, c.b), (0x1C, 0x1B, 0x19));
                Paint::None
            }
            PaintView::Unresolved => panic!("the gradient is defined"),
        }
    });
    assert_eq!(seen, [PaintSlot::Fill, PaintSlot::Fill]);
    let out = rasterize_document_at(&doc, 16, 16).expect("renders");
    assert_eq!(px(&out.buffer, 8, 8), [0, 0, 255, 255], "the skipped ink lets the red tile show");
}

#[test]
fn data_layer_is_never_paint_input() {
    let plain =
        ICON.replace(" data-layer=\"background\"", "").replace(" data-layer=\"symbol\"", "");
    let tagged = rasterize_document_at(&parse_svg(ICON).expect("parses"), 16, 16).expect("renders");
    let untagged =
        rasterize_document_at(&parse_svg(&plain).expect("parses"), 16, 16).expect("renders");
    assert_eq!(tagged.buffer, untagged.buffer);
}
