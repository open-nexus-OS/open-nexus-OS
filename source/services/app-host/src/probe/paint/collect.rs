// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Scene WALKING for the paint pass: the pre-order text collection whose
//! numbering the row painter indexes by, the absolute-pass rule that
//! numbering has to mirror, and the caret probe that rides the same walk.
//!
//! Split from `paint.rs` because it is traversal, not rasterisation: nothing
//! here touches a pixel, and everything here has to agree with `path_to_box_id`
//! on the order nodes are counted in. Keeping the three walkers together makes
//! that agreement visible instead of spread across a 600-line file.

// Deliberately no `use super::*`: every type this walker touches is named in
// full, so the module stays readable next to `paint.rs`'s glob.

/// Pre-order text collection (index parallels `LayoutBox::node_id` − 1;
/// the same three-consumer numbering as windowd's demo mount — do not
/// reorder emission). `boxes` are the layout's of this scene and `prepared` the store it was
/// laid out with: a text gets the line ends of its box.
pub(in crate::probe) fn collect_texts(
    node: &nexus_layout_types::LayoutNode,
    index: &mut usize,
    boxes: &[nexus_layout::LayoutBox],
    prepared: &nexus_text_baked::PreparedTexts,
    out: &mut alloc::vec::Vec<crate::layout_diff::TextRun>,
) {
    use nexus_layout_types::LayoutNode as N;
    *index += 1;
    match node {
        N::Text(text, _) => {
            let c = text.style.color;
            let mut run = run_of(*index, text.content.as_str(), &text.style, [c.b, c.g, c.r, c.a]);
            if let Some(b) = boxes.get(*index - 1).filter(|b| b.node_id == *index) {
                break_run(&mut run, text, b, prepared);
            }
            out.push(run);
        }
        N::TextInput(input, _) => {
            // RFC-0075 Phase 8c: a TextField's typed content (already
            // bullet-masked for `secure`) — or its dimmed placeholder
            // while empty. This arm was MISSING: no TextField ever
            // painted its text (the store/insert side was always fine).
            let c = input.style.color;
            if !input.content.as_str().is_empty() {
                out.push(run_of(
                    *index,
                    input.content.as_str(),
                    &input.style,
                    [c.b, c.g, c.r, c.a],
                ));
            } else if let Some(placeholder) = &input.placeholder {
                // The builder's theme colour (`labelTertiary`); without one the content colour at
                // a third of its alpha — a fade, never a darkening (dark text stays dark at full
                // alpha, which made a light-mode placeholder read as typed text).
                let p = input
                    .placeholder_color
                    .unwrap_or(nexus_layout_types::Rgba8 { a: c.a / 3, ..c });
                out.push(run_of(*index, placeholder.as_str(), &input.style, [p.b, p.g, p.r, p.a]));
            } else {
                // Empty field without placeholder: keep an (empty) run —
                // the caret bar anchors to a paint entry.
                out.push(run_of(*index, "", &input.style, [c.b, c.g, c.r, c.a]));
            }
        }
        N::Stack(_, _, children) => {
            // Engine visit order: in-flow children first, `.overlay()`
            // (Position::Absolute) children AFTER them — node ids are
            // assigned at visit time, and a counter walking declaration
            // order bound every text behind a non-last open overlay to the
            // wrong box (menu labels painted into placeholder stacks).
            for child in children.iter().filter(|c| !is_absolute(c)) {
                collect_texts(child, index, boxes, prepared, out);
            }
            for child in children.iter().filter(|c| is_absolute(c)) {
                collect_texts(child, index, boxes, prepared, out);
            }
        }
        N::Grid(_, _, children) => {
            for child in children {
                collect_texts(child, index, boxes, prepared, out);
            }
        }
        _ => {}
    }
}

/// Gives `run` the line ends of its box, as the layout broke it (RFC-0057): the box's width and
/// the text's own maximum are the bound, a `.textFit` size is the one the layout chose. Several
/// lines of a fitted text lie one fitted line box apart (the engine's `textfit.rs` scales it so).
fn break_run(
    run: &mut crate::layout_diff::TextRun,
    text: &nexus_layout_types::TextNode,
    b: &nexus_layout::LayoutBox,
    prepared: &nexus_text_baked::PreparedTexts,
) {
    let width = match text.max_width.or(text.item.max_width) {
        Some(max) => b.rect.width.min(max),
        None => b.rect.width,
    };
    let mut ends = |style: &nexus_layout_types::TextStyle| {
        prepared.line_ends(text.content.as_str(), style, width, text.max_lines, &mut run.ends);
    };
    let Some(px) = b.text_px else { return ends(&text.style) };
    ends(&nexus_layout_types::TextStyle { font_size: px, ..text.style.clone() });
    let size = i64::from(text.style.font_size.0);
    if !run.ends.is_empty() && size > 0 {
        let fitted = (i64::from(run.line) * i64::from(px.0) + size / 2) / size;
        run.line = fitted.clamp(1, 4095) as i32;
    }
}

impl crate::probe::state::DslApp {
    /// What a layout at a NEW width took from the prepared texts: `prepared` and `walked` are 0
    /// when a resize costs arithmetic alone (RFC-0057). Said for a width change only, and a
    /// bounded number of times: a line for every relayout would put typing rhythm into the log.
    /// The counts are taken every time, so none of what was typed adds up into the next line.
    pub(in crate::probe) fn report_texts(&mut self) {
        let counts = self.prepared.take_counts();
        let (width, left) = self.texts_told;
        if width == self.w || left == 0 {
            return;
        }
        self.texts_told = (self.w, left - 1);
        super::raw_marker(&alloc::format!(
            "apphost: texts w={} prepared={} walked={} words={} store={}/{}",
            self.w,
            counts.prepared,
            counts.walked,
            counts.walked_words,
            counts.bytes,
            counts.entries
        ));
    }
}

/// One run of `content` set in `style` (RFC-0116: the face, the tracking and the line box the
/// layout measured it with — the painter must add the same).
fn run_of(
    node: usize,
    content: &str,
    style: &nexus_layout_types::TextStyle,
    color: [u8; 4],
) -> crate::layout_diff::TextRun {
    use nexus_text_baked::measure_text::BakedTextMeasure;
    crate::layout_diff::TextRun {
        node,
        content: alloc::string::String::from(content),
        font: BakedTextMeasure::font(style),
        color,
        weight: style.font_weight,
        tracking: BakedTextMeasure::tracking(style),
        line: BakedTextMeasure::line_box(style) as i32,
        align: style.text_align,
        ends: alloc::vec::Vec::new(),
    }
}

/// Whether the engine defers this child to the absolute pass (a Stack's
/// `.overlay()` children get their node ids AFTER every in-flow sibling).
pub(super) fn is_absolute(node: &nexus_layout_types::LayoutNode) -> bool {
    node.item().position.is_out_of_flow()
}

/// Pre-order walk to the focused TextInput: same traversal/count contract as
/// `collect_texts` (ids must line up with the paint entries).
pub(in crate::probe) fn caret_input<'a>(
    node: &'a nexus_layout_types::LayoutNode,
    index: &mut usize,
    target: usize,
    inside: bool,
) -> Option<(usize, &'a str, nexus_text_baked::FontSize, nexus_text_baked::Tracking, [u8; 4])> {
    use nexus_layout_types::LayoutNode as N;
    *index += 1;
    let here = *index;
    let inside = inside || here == target;
    match node {
        N::TextInput(input, _) if inside => {
            use nexus_text_baked::measure_text::BakedTextMeasure;
            let (font, tracking) =
                (BakedTextMeasure::font(&input.style), BakedTextMeasure::tracking(&input.style));
            // The caret's colour: the field's tint (the builder resolved it), else the text's.
            let c = input.caret_color.unwrap_or(input.style.color);
            Some((here, input.content.as_str(), font, tracking, [c.b, c.g, c.r, c.a]))
        }
        N::Stack(_, _, children) => {
            // Same visit order as the engine and `collect_texts`: in-flow
            // children first, absolute (`.overlay()`) children after.
            for child in children.iter().filter(|c| !is_absolute(c)) {
                if let Some(hit) = caret_input(child, index, target, inside) {
                    return Some(hit);
                }
            }
            for child in children.iter().filter(|c| is_absolute(c)) {
                if let Some(hit) = caret_input(child, index, target, inside) {
                    return Some(hit);
                }
            }
            None
        }
        N::Grid(_, _, children) => {
            for child in children {
                if let Some(hit) = caret_input(child, index, target, inside) {
                    return Some(hit);
                }
            }
            None
        }
        _ => None,
    }
}

/// One-shot, bounded dump of the TEXT runs and the face each will actually be
/// painted with — the counterpart of `dump_handler_boxes`.
///
/// Exists because "renders fine on host, blank on device" has no other signal:
/// the scene, the layout and the run count can all be correct while the glyph
/// pass draws nothing, and `texts=N` only reports the count. Printing each run's
/// length, its resolved face and its box turns that into one boot — never its
/// content: a run may be a file's name or what somebody typed.
pub(in crate::probe) fn dump_text_runs(
    texts: &[crate::layout_diff::TextRun],
    boxes: &[nexus_layout::LayoutBox],
) {
    super::raw_marker(&alloc::format!("apphost: {} text runs", texts.len()));
    for t in texts.iter().take(8) {
        let b = boxes.iter().find(|b| b.node_id == t.node);
        let painted = b.and_then(|b| b.text_px).map_or(t.font, |px| {
            nexus_text_baked::FontSize::nearest(
                px.0,
                nexus_text_baked::measure_text::BakedTextMeasure::weight(t.weight),
            )
        });
        super::raw_marker(&alloc::format!(
            "apphost: run chars={} face={:?} px={:?} box={:?}",
            t.content.chars().count(),
            painted,
            b.and_then(|b| b.text_px).map(|p| p.0),
            b.map(|b| (b.rect.x.0, b.rect.y.0, b.rect.width.0, b.rect.height.0)),
        ));
    }
}
