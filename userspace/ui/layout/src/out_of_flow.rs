// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: placing a stack's OUT-OF-FLOW children (`Position::Absolute`, `Position::Page`)
//! after its in-flow ones — one rule for the row and the column path. An absolute child sits in
//! the parent's content box (with `flex_grow` it FILLS it: the `.overlay()` contract); a page
//! layer (`.overlay(page)`) fills the PAGE — the surface the layout runs for — wherever it is
//! declared: no ancestor clips it, no ancestor's scroll moves it, and its box keeps its place in
//! node and box order (design artifacts: the full launcher is `position: absolute; inset: 0`
//! inside the shell, after the workspace and before the dock).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; engine_tests (overlay fill)
//! ADR: docs/adr/0030-layout-engine-deterministic-pretext.md

use crate::boxes::{LayoutBox, PlaceCtx};
use crate::constraints::child_constraints;
use crate::engine::{LayoutConstraints, LayoutEngine};
use crate::error::LayoutError;
use alloc::vec::Vec;
use nexus_layout_types::{FlexItem, FxPx, LayoutNode, MeasureText, Position, Rect};

impl LayoutEngine {
    /// Places one out-of-flow `child` of a stack whose content box starts at `at.0, at.1` and is
    /// `at.2` wide.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn place_out_of_flow(
        &self,
        child: &LayoutNode,
        item: FlexItem,
        at: (FxPx, FxPx, FxPx),
        constraints: LayoutConstraints,
        depth: usize,
        parent_clip: Option<Rect>,
        ctx: PlaceCtx,
        scroll_offset: (FxPx, FxPx),
        measure: &dyn MeasureText,
        node_count: &mut usize,
        boxes: &mut Vec<LayoutBox>,
    ) -> Result<(), LayoutError> {
        let (content_x, content_y, content_width) = at;
        if item.position == Position::Page {
            let (page_w, page_h) = ctx.page;
            let width = page_w.saturating_sub(item.margin.horizontal());
            let height = page_h.map(|h| h.saturating_sub(item.margin.vertical()));
            let child_c =
                LayoutConstraints::definite(width, height).with_text_px(constraints.text_px);
            let page_ctx = PlaceCtx { scroll_root: None, ..ctx };
            self.place_node(
                child,
                item.margin.left,
                item.margin.top,
                child_c,
                depth + 1,
                None,
                page_ctx,
                (FxPx::ZERO, FxPx::ZERO),
                measure,
                node_count,
                boxes,
            )?;
            return Ok(());
        }
        let child_x = content_x + item.margin.left;
        let child_y = content_y + item.margin.top;
        let child_width = content_width.saturating_sub(item.margin.horizontal());
        // Overlay contract: an absolute child WITH `flex_grow` FILLS the parent's content box
        // (definite constraints — the viewport-root fill semantic). Plain absolutes keep content
        // sizing (pips).
        let child_c = if item.flex_grow > 0 {
            LayoutConstraints::definite(child_width, constraints.max_height)
                .with_text_px(constraints.text_px)
        } else {
            child_constraints(constraints, item, child_width, constraints.max_height)
        };
        self.place_node(
            child,
            child_x,
            child_y,
            child_c,
            depth + 1,
            parent_clip,
            ctx,
            scroll_offset,
            measure,
            node_count,
            boxes,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::LayoutEngine;
    use alloc::vec;
    use alloc::vec::Vec;
    use nexus_layout_types::{
        Align, EdgeInsets, FlexItem, FxPx, LayoutNode, LineLayout, MeasureText, Overflow, Position,
        PreparedTextHandle, Stack, TextContent, TextStyle, VisualStyle,
    };

    struct NoText;
    impl MeasureText for NoText {
        fn prepare(&self, _: &TextContent, _: &TextStyle) -> PreparedTextHandle {
            PreparedTextHandle(0)
        }
        fn measure_width(&self, _: &PreparedTextHandle) -> FxPx {
            FxPx::ZERO
        }
        fn layout_lines(&self, _: &PreparedTextHandle, _: FxPx, _: Option<u32>) -> LineLayout {
            LineLayout { lines: Vec::new(), natural_width: FxPx::ZERO }
        }
    }

    fn stack(item: FlexItem, height: Option<i32>, kids: Vec<LayoutNode>) -> LayoutNode {
        let h = height.map(FxPx);
        let s = Stack { item, min_height: h, max_height: h, ..Stack::default() };
        LayoutNode::Stack(s, VisualStyle::default(), kids)
    }

    /// A 1280 × 800 page: a 36 px bar, a band that clips (padding 24) holding a pip and a page
    /// sheet, a 56 px dock.
    fn page(sheet: Position) -> Vec<(i32, i32, i32, i32)> {
        let out = |position| FlexItem { position, flex_grow: 1, ..FlexItem::default() };
        let band = Stack {
            item: FlexItem { flex_grow: 1, ..FlexItem::default() },
            padding: EdgeInsets::all(FxPx(24)),
            overflow: Overflow::Hidden,
            ..Stack::default()
        };
        let band = LayoutNode::Stack(
            band,
            VisualStyle::default(),
            vec![stack(out(sheet), None, vec![]), stack(FlexItem::default(), Some(20), vec![])],
        );
        let kids = vec![
            stack(FlexItem::default(), Some(36), vec![]),
            band,
            stack(FlexItem::default(), Some(56), vec![]),
        ];
        let root = LayoutNode::Stack(
            Stack { align: Align::Stretch, ..Stack::default() },
            VisualStyle::default(),
            kids,
        );
        let r = LayoutEngine::new()
            .layout_with_viewport(&root, FxPx(1280), Some(FxPx(800)), &NoText)
            .expect("lays out");
        r.boxes.iter().map(|b| (b.rect.x.0, b.rect.y.0, b.rect.width.0, b.rect.height.0)).collect()
    }

    #[test]
    fn a_page_layer_fills_the_surface_from_inside_a_band() {
        let boxes = page(Position::Page);
        // root, bar, band, in-flow pip, the sheet (out of flow: after the pip), dock.
        assert_eq!(boxes.len(), 6);
        assert_eq!(boxes[4], (0, 0, 1280, 800), "the sheet is the page: {boxes:?}");
    }

    #[test]
    fn an_absolute_layer_still_fills_only_its_parent() {
        let boxes = page(Position::Absolute);
        // The band: 1280 wide from y 36, padding 24 — the layer starts in its content box.
        assert_eq!(boxes[2].0..boxes[2].2, 0..1280, "{boxes:?}");
        assert_eq!((boxes[4].0, boxes[4].1, boxes[4].2), (24, 60, 1232), "{boxes:?}");
    }

    #[test]
    fn a_page_layer_is_not_clipped_by_its_band() {
        let root = {
            let out = FlexItem { position: Position::Page, flex_grow: 1, ..FlexItem::default() };
            let band = Stack {
                item: FlexItem { flex_grow: 1, ..FlexItem::default() },
                overflow: Overflow::Hidden,
                ..Stack::default()
            };
            let band =
                LayoutNode::Stack(band, VisualStyle::default(), vec![stack(out, None, vec![])]);
            stack(
                FlexItem::default(),
                None,
                vec![stack(FlexItem::default(), Some(36), vec![]), band],
            )
        };
        let r = LayoutEngine::new()
            .layout_with_viewport(&root, FxPx(1280), Some(FxPx(800)), &NoText)
            .expect("lays out");
        let sheet = r.boxes.last().expect("the sheet");
        assert_eq!(sheet.clip_rect, None, "a page layer escapes the band's clip");
    }
}
