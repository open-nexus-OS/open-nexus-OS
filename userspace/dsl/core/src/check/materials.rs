// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! One blur per stack (RFC-0116): only the surface that sits on the wallpaper blurs. A node with
//! a blur material (`panel`, `window`, `dock`, `thin`, `ultraThin` — or the `Panel` widget, which
//! is a panel unless its material says otherwise) inside another one is NX0414.
//!
//! A `.lift(dock)` container is a region root too (its pixels are composed above the windows as
//! one region): a lift inside a blur, or a blur inside a lift, is NX0414 as well — the pixels
//! would sit in two regions.
//!
//! The walk sees one page or component body: a component instantiated inside a blur is not
//! followed into (its body is checked on its own), so the rule is exact within a body and the
//! compositor's one-region-per-stack is the backstop across bodies.

use super::Model;
use crate::ast::{Expr, ViewNode, WidgetNode};
use crate::diag::{DiagCode, Diagnostic};
use crate::registry;
use alloc::{format, vec::Vec};

pub(super) fn run(model: &Model<'_>, diags: &mut Vec<Diagnostic>) {
    for page in &model.pages {
        walk(&page.view, false, diags);
    }
    for component in &model.components {
        walk(&component.view, false, diags);
    }
}

/// The material a widget's `.material(…)` names, if it names one by token.
fn material_of(widget: &WidgetNode) -> Option<&str> {
    let call = widget.modifiers.iter().find(|m| m.name.text == "material")?;
    match &call.args.first()?.value {
        Expr::Path { segments, .. } if segments.len() == 1 => Some(segments[0].text.as_str()),
        _ => None,
    }
}

/// Whether this widget blurs what lies behind it.
fn blurs(widget: &WidgetNode) -> bool {
    match material_of(widget) {
        Some(material) => registry::BLUR_MATERIALS.contains(&material),
        None => widget.name.text == "Panel",
    }
}

/// Whether this widget lifts its own pixels above the windows (`.lift(dock)`).
fn lifts(widget: &WidgetNode) -> bool {
    widget.modifiers.iter().any(|m| m.name.text == "lift")
}

fn walk(node: &ViewNode, inside_blur: bool, diags: &mut Vec<Diagnostic>) {
    match node {
        ViewNode::Widget(widget) => {
            let lift = lifts(widget);
            let blur = blurs(widget) || lift;
            if blur && inside_blur {
                let message = if lift {
                    format!(
                        "`{}` lifts inside a region — a `.lift` inside a blur (or a blur inside a \
                         `.lift`) would put its pixels in two regions",
                        widget.name.text
                    )
                } else {
                    format!(
                        "`{}` blurs inside a blur — a layer on a blur surface is \
                         `.material(card)` (no blur) or opaque (`pane`, `overlay`)",
                        widget.name.text
                    )
                };
                diags.push(Diagnostic::new(DiagCode::NestedBlur, widget.span, message));
            }
            let inside = inside_blur || blur;
            for child in &widget.children {
                walk(child, inside, diags);
            }
            for binding in &widget.slot_bodies {
                for child in &binding.body {
                    walk(child, inside, diags);
                }
            }
        }
        ViewNode::If { arms, els, .. } => {
            for (_, body) in arms {
                for child in body {
                    walk(child, inside_blur, diags);
                }
            }
            for child in els {
                walk(child, inside_blur, diags);
            }
        }
        ViewNode::For { body, .. } => {
            for child in body {
                walk(child, inside_blur, diags);
            }
        }
        ViewNode::Collection(collection) => {
            for child in &collection.body {
                walk(child, inside_blur, diags);
            }
        }
        ViewNode::Match { arms, .. } => {
            for arm in arms {
                for child in &arm.body {
                    walk(child, inside_blur, diags);
                }
            }
        }
        ViewNode::Slot { .. } => {}
    }
}
