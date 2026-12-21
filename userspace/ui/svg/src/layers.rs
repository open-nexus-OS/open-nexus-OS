// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Build-time operations on a parsed document for the app-icon bake (RFC-0056 amendment
//! 2026-12-20): keep one `data-layer` group (`retain_layer`), and swap every paint through a
//! caller's map (`map_paints`) — the bake renders each colour role of an icon in its own basis
//! colour, so the premultiplied channels are the roles' visible weights. Neither ever reads
//! `data-layer` as paint input; a document never touched by them renders as before.

use alloc::vec::Vec as AVec;

use crate::elements::{Color, GradientStop, Paint, SvgDocument, SvgElement};

/// Which paint of a shape `map_paints` is asking about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaintSlot {
    Fill,
    Stroke,
}

/// A paint as the map sees it: a solid colour (its alpha carries `fill-opacity` /
/// `stroke-opacity`), or a gradient's stops (the reference resolved through the defs).
#[derive(Debug, Clone, Copy)]
pub enum PaintView<'a> {
    Solid(Color),
    Gradient(&'a [GradientStop]),
    /// A gradient reference the document does not define.
    Unresolved,
}

/// Keeps only the groups tagged `data-layer="<layer>"` (with their subtrees); a shape outside
/// every tagged group, and a group tagged otherwise, are dropped. Untagged groups stay as the
/// path to a kept group. Returns whether the layer was there.
pub fn retain_layer(doc: &mut SvgDocument, layer: &str) -> bool {
    let mut found = false;
    let elements = core::mem::take(&mut doc.elements);
    doc.elements = retain_in(elements, layer, &mut found);
    found
}

fn retain_in(elements: AVec<SvgElement>, layer: &str, found: &mut bool) -> AVec<SvgElement> {
    let mut out = AVec::new();
    for element in elements {
        match element {
            SvgElement::Group { children, transform, opacity, layer: Some(tag) } => {
                if tag == layer {
                    *found = true;
                    out.push(SvgElement::Group { children, transform, opacity, layer: Some(tag) });
                }
            }
            SvgElement::Group { children, transform, opacity, layer: None } => {
                let kept = retain_in(children, layer, found);
                if !kept.is_empty() {
                    out.push(SvgElement::Group { children: kept, transform, opacity, layer: None });
                }
            }
            gradient @ (SvgElement::LinearGradient { .. } | SvgElement::RadialGradient { .. }) => {
                out.push(gradient);
            }
            _ => {}
        }
    }
    out
}

/// Every `data-layer` tag in the document, in document order (a tag nested in a tagged group
/// is listed too — the asset gate refuses that shape).
#[must_use]
pub fn layer_tags(doc: &SvgDocument) -> AVec<&str> {
    let mut tags = AVec::new();
    collect_tags(&doc.elements, &mut tags);
    tags
}

fn collect_tags<'a>(elements: &'a [SvgElement], tags: &mut AVec<&'a str>) {
    for element in elements {
        if let SvgElement::Group { children, layer, .. } = element {
            if let Some(tag) = layer {
                tags.push(tag.as_str());
            }
            collect_tags(children, tags);
        }
    }
}

/// Replaces every fill and stroke paint with what `map` returns for it (`Paint::None` skips
/// that paint). Absent paints and `none` are not offered.
pub fn map_paints(doc: &mut SvgDocument, map: &mut dyn FnMut(PaintSlot, PaintView<'_>) -> Paint) {
    let mut elements = core::mem::take(&mut doc.elements);
    for element in &mut elements {
        map_element(element, doc, map);
    }
    doc.elements = elements;
}

fn map_element(
    element: &mut SvgElement,
    doc: &SvgDocument,
    map: &mut dyn FnMut(PaintSlot, PaintView<'_>) -> Paint,
) {
    let (fill, stroke) = match element {
        SvgElement::Group { children, .. } => {
            for child in children {
                map_element(child, doc, map);
            }
            return;
        }
        SvgElement::Path { fill, stroke, .. }
        | SvgElement::Rect { fill, stroke, .. }
        | SvgElement::Circle { fill, stroke, .. }
        | SvgElement::Ellipse { fill, stroke, .. }
        | SvgElement::Polygon { fill, stroke, .. } => (Some(fill), stroke),
        SvgElement::Line { stroke, .. } => (None, stroke),
        SvgElement::LinearGradient { .. } | SvgElement::RadialGradient { .. } => return,
    };
    if let Some(fill) = fill {
        remap(fill, PaintSlot::Fill, doc, map);
    }
    remap(stroke, PaintSlot::Stroke, doc, map);
}

fn remap(
    paint: &mut Option<Paint>,
    slot: PaintSlot,
    doc: &SvgDocument,
    map: &mut dyn FnMut(PaintSlot, PaintView<'_>) -> Paint,
) {
    let view = match paint {
        Some(Paint::Color(c)) => PaintView::Solid(*c),
        Some(Paint::GradientRef(id)) => match doc.defs.get(id.as_str()) {
            Some(
                SvgElement::LinearGradient { stops, .. } | SvgElement::RadialGradient { stops, .. },
            ) => PaintView::Gradient(stops),
            _ => PaintView::Unresolved,
        },
        Some(Paint::None) | None => return,
    };
    *paint = Some(map(slot, view));
}
