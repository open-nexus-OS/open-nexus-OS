// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Unit tests for the deterministic layout engine covering empty layouts, text
//! measurement, column/row flex layout, grid layout, node limits, div-by-zero edge cases,
//! visual style propagation, and shrink-respecting flex children.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_SCOPE: Layout engine (flex, grid, text, visual styles)
//! TEST_SCENARIOS: 11 tests (empty, text, col, row, node count, depth, grid, grid_div0,
//! visual_style_propagated, column_shrink_respects_zero_shrink_children,
//! vertical_scroll_viewport_width_never_squeezes_siblings,
//! a_wrapped_text_in_a_row_has_the_height_it_is_placed_with)
//! ADR: docs/adr/0030-layout-engine-deterministic-pretext.md

#[cfg(test)]
mod tests {
    use crate::engine::LayoutEngine;
    use crate::error::LayoutError;
    use nexus_layout_types::{
        Align, Direction, EdgeInsets, FlexItem, FontWeight, Fraction, FxPx, Grid, GridTracks,
        Justify, LayoutNode, LineHeight, LineLayout, LineMetrics, MeasureText, PreparedTextHandle,
        TextAlign, TextContent, TextNode, TextStyle, VisualStyle, WhiteSpace,
    };

    struct MockMeasure {
        char_width: FxPx,
    }
    impl MeasureText for MockMeasure {
        fn prepare(&self, content: &TextContent, _: &TextStyle) -> PreparedTextHandle {
            PreparedTextHandle(content.as_str().chars().count())
        }
        fn measure_width(&self, handle: &PreparedTextHandle) -> FxPx {
            self.char_width * handle.0 as i32
        }
        fn layout_lines(
            &self,
            handle: &PreparedTextHandle,
            width: FxPx,
            _: Option<u32>,
        ) -> LineLayout {
            let natural_width = self.measure_width(handle);
            let line_width = natural_width.min(width);
            LineLayout {
                lines: vec![LineMetrics {
                    text_range: 0..handle.0,
                    width: line_width,
                    baseline: FxPx::new(16),
                    height: FxPx::new(20),
                }],
                natural_width,
            }
        }
    }
    fn px(v: i32) -> FxPx {
        FxPx::new(v)
    }
    fn text_style() -> TextStyle {
        TextStyle {
            font_size: px(16),
            font_weight: FontWeight::Normal,
            line_height: LineHeight::Absolute(px(20)),
            text_align: TextAlign::Left,
            color: nexus_layout_types::Rgba8::WHITE,
            white_space: WhiteSpace::Normal,
            tracking_milli_em: 0,
            tabular: false,
        }
    }
    fn txt(s: &str) -> LayoutNode {
        LayoutNode::Text(
            TextNode {
                id: None,
                content: TextContent::new(s),
                style: text_style(),
                item: FlexItem::default(),
                max_lines: None,
                min_width: None,
                max_width: None,
            },
            VisualStyle::default(),
        )
    }
    fn s_col(c: Vec<LayoutNode>) -> LayoutNode {
        LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: None,
                direction: Direction::Column,
                gap: px(4),
                padding: EdgeInsets::all(px(8)),
                align: Align::Start,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Visible,
                flex_wrap: false,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem::default(),
                text_fit: None,
                lift: false,
            },
            VisualStyle::default(),
            c,
        )
    }

    #[test]
    fn empty() {
        let r = LayoutEngine::new()
            .layout(&s_col(vec![]), px(800), &MockMeasure { char_width: px(0) })
            .unwrap();
        assert_eq!(r.content_height, px(16));
    }
    #[test]
    fn text() {
        let r = LayoutEngine::new()
            .layout(&txt("x"), px(800), &MockMeasure { char_width: px(100) })
            .unwrap();
        assert_eq!(r.boxes[0].rect.width, px(100));
    }
    #[test]
    fn col() {
        let r = LayoutEngine::new()
            .layout(&s_col(vec![txt("a"), txt("b")]), px(200), &MockMeasure { char_width: px(50) })
            .unwrap();
        assert_eq!(r.boxes.len(), 3);
        assert_eq!(r.boxes[1].rect.y, px(8));
        assert_eq!(r.boxes[2].rect.y, px(32));
    }
    #[test]
    fn row() {
        let s = LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: None,
                direction: Direction::Row,
                gap: px(4),
                padding: EdgeInsets::all(px(8)),
                align: Align::Start,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Visible,
                flex_wrap: false,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem::default(),
                text_fit: None,
                lift: false,
            },
            VisualStyle::default(),
            vec![txt("a"), txt("b")],
        );
        let r =
            LayoutEngine::new().layout(&s, px(200), &MockMeasure { char_width: px(30) }).unwrap();
        assert_eq!(r.boxes[1].rect.x, px(8));
        assert_eq!(r.boxes[2].rect.x, px(42));
    }
    #[test]
    fn a_scene_has_as_many_elements_as_memory_holds() {
        let rows = (0..200).map(|_| s_col((0..100).map(|_| txt("a")).collect())).collect();
        let r = LayoutEngine::new()
            .layout(&s_col(rows), px(100), &MockMeasure { char_width: px(10) })
            .unwrap();
        assert_eq!(r.boxes.len(), 1 + 200 + 20_000);
    }
    #[test]
    fn test_reject_a_scene_nested_deeper_than_the_stack_allows() {
        let nested = (0..4).fold(txt("a"), |inner, _| s_col(vec![inner]));
        let r = LayoutEngine::with_max_depth(3).layout(
            &nested,
            px(100),
            &MockMeasure { char_width: px(10) },
        );
        assert_eq!(r.err(), Some(LayoutError::TooDeep { max: 3, actual: 4 }));
    }
    #[test]
    fn grid() {
        let g = LayoutNode::Grid(
            Grid {
                id: None,
                tracks: GridTracks::Columns(vec![Fraction(1), Fraction(2), Fraction(1)]),
                gap: px(8),
                row_gap: Some(px(4)),
                padding: EdgeInsets::all(px(8)),
                overflow: nexus_layout_types::Overflow::Visible,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem::default(),
                text_fit: None,
            },
            VisualStyle::default(),
            vec![txt("a"), txt("b"), txt("c"), txt("d"), txt("e")],
        );
        let r =
            LayoutEngine::new().layout(&g, px(400), &MockMeasure { char_width: px(80) }).unwrap();
        assert_eq!(r.boxes.len(), 6);
        assert_eq!(r.boxes[1].rect.y, px(8));
        assert_eq!(r.boxes[4].rect.y, px(32));
    }
    /// TASK-0067B: a cell that declares `.grow(1)` fills its track (cards in a grid); a
    /// cell without it keeps its content width — existing grids are unchanged.
    #[test]
    fn grid_grow_cell_fills_its_track() {
        let cell = |grow: u32| {
            let LayoutNode::Stack(mut stack, vs, kids) = s_col(vec![txt("x")]) else {
                unreachable!("s_col builds a stack")
            };
            stack.item.flex_grow = grow;
            LayoutNode::Stack(stack, vs, kids)
        };
        let g = LayoutNode::Grid(
            Grid {
                id: None,
                tracks: GridTracks::Columns(vec![Fraction(1), Fraction(1)]),
                gap: px(8),
                row_gap: None,
                padding: EdgeInsets::zero(),
                overflow: nexus_layout_types::Overflow::Visible,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem::default(),
                text_fit: None,
            },
            VisualStyle::default(),
            vec![cell(1), cell(0)],
        );
        let r =
            LayoutEngine::new().layout(&g, px(408), &MockMeasure { char_width: px(10) }).unwrap();
        // Track width = (408 - 8) / 2 = 200. Box 1 = the growing cell, box 3 = the other.
        assert_eq!(r.boxes[1].rect.width, px(200), "the grow cell fills its track");
        assert_eq!(r.boxes[3].rect.x, px(208));
        assert_eq!(r.boxes[3].rect.width, px(26), "content width: 10 + 2x8 padding");
    }
    #[test]
    fn grid_div0() {
        let g = LayoutNode::Grid(
            Grid {
                id: None,
                tracks: GridTracks::Columns(vec![Fraction(0), Fraction(0)]),
                gap: px(8),
                row_gap: None,
                padding: EdgeInsets::zero(),
                overflow: nexus_layout_types::Overflow::Visible,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem::default(),
                text_fit: None,
            },
            VisualStyle::default(),
            vec![],
        );
        assert!(matches!(
            LayoutEngine::new().layout(&g, px(400), &MockMeasure { char_width: px(80) }),
            Err(LayoutError::DivByZero)
        ));
    }
    #[test]
    fn visual_style_propagated() {
        let vs = VisualStyle {
            background: Some(nexus_layout_types::Rgba8::WHITE),
            ..Default::default()
        };
        let node = LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: None,
                direction: Direction::Column,
                gap: px(0),
                padding: EdgeInsets::zero(),
                align: Align::Start,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Visible,
                flex_wrap: false,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem::default(),
                text_fit: None,
                lift: false,
            },
            vs.clone(),
            vec![],
        );
        let r =
            LayoutEngine::new().layout(&node, px(100), &MockMeasure { char_width: px(0) }).unwrap();
        assert_eq!(r.boxes[0].visual.background, Some(nexus_layout_types::Rgba8::WHITE));
    }

    #[test]
    fn column_shrink_respects_zero_shrink_children() {
        let fixed = LayoutNode::Text(
            TextNode {
                id: Some("fixed"),
                content: TextContent::new("fixed"),
                style: text_style(),
                item: FlexItem { flex_shrink: 0, ..FlexItem::default() },
                max_lines: None,
                min_width: None,
                max_width: None,
            },
            VisualStyle::default(),
        );
        let flex = LayoutNode::Text(
            TextNode {
                id: Some("flex"),
                content: TextContent::new("flex"),
                style: text_style(),
                item: FlexItem { flex_shrink: 1, ..FlexItem::default() },
                max_lines: None,
                min_width: None,
                max_width: None,
            },
            VisualStyle::default(),
        );
        let root = LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: Some("root"),
                direction: Direction::Column,
                gap: px(4),
                padding: EdgeInsets::all(px(8)),
                align: Align::Stretch,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Visible,
                flex_wrap: false,
                min_width: Some(px(120)),
                max_width: Some(px(120)),
                min_height: Some(px(40)),
                max_height: Some(px(40)),
                item: FlexItem::default(),
                text_fit: None,
                lift: false,
            },
            VisualStyle::default(),
            vec![fixed, flex],
        );
        let r = LayoutEngine::new()
            .layout(&root, px(120), &MockMeasure { char_width: px(10) })
            .unwrap();
        let fixed = r.boxes.iter().find(|b| b.id == Some("fixed")).unwrap();
        let flex = r.boxes.iter().find(|b| b.id == Some("flex")).unwrap();
        assert_eq!(fixed.rect.height, px(20));
        assert!(flex.rect.height < px(20));
        assert_eq!(flex.rect.y, fixed.rect.y + fixed.rect.height + px(4));
    }

    /// A vertical scroll viewport's CONTENT width must not leak into the
    /// parent flex negotiation (settings: the overview grid measured wider
    /// than the window through the content pane's scroller and the row
    /// deficit squeezed the fixed sidebar). The viewport measures width 0 and
    /// a column parent stretches it to the pane width at placement.
    #[test]
    fn vertical_scroll_viewport_width_never_squeezes_siblings() {
        let wide_text = LayoutNode::Text(
            TextNode {
                id: Some("wide"),
                content: TextContent::new("this content is far wider than the row"),
                style: text_style(),
                item: FlexItem::default(),
                max_lines: None,
                min_width: None,
                max_width: None,
            },
            VisualStyle::default(),
        );
        let scroller = LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: Some("scroller"),
                direction: Direction::Column,
                gap: px(0),
                padding: EdgeInsets::all(px(0)),
                align: Align::Start,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Scroll(
                    nexus_layout_types::ScrollAxis::Vertical,
                ),
                flex_wrap: false,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem { flex_grow: 1, ..FlexItem::default() },
                text_fit: None,
                lift: false,
            },
            VisualStyle::default(),
            vec![wide_text],
        );
        let pane = LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: Some("pane"),
                direction: Direction::Column,
                gap: px(0),
                padding: EdgeInsets::all(px(0)),
                align: Align::Start,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Visible,
                flex_wrap: false,
                min_width: None,
                max_width: None,
                min_height: None,
                max_height: None,
                item: FlexItem { flex_grow: 1, ..FlexItem::default() },
                text_fit: None,
                lift: false,
            },
            VisualStyle::default(),
            vec![scroller],
        );
        let sidebar = LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: Some("sidebar"),
                direction: Direction::Column,
                gap: px(0),
                padding: EdgeInsets::all(px(0)),
                align: Align::Start,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Visible,
                flex_wrap: false,
                min_width: Some(px(80)),
                max_width: Some(px(80)),
                min_height: None,
                max_height: None,
                item: FlexItem::default(),
                text_fit: None,
                lift: false,
            },
            VisualStyle::default(),
            vec![],
        );
        let root = LayoutNode::Stack(
            nexus_layout_types::Stack {
                id: Some("root"),
                direction: Direction::Row,
                gap: px(0),
                padding: EdgeInsets::all(px(0)),
                align: Align::Stretch,
                justify: Justify::Start,
                overflow: nexus_layout_types::Overflow::Visible,
                flex_wrap: false,
                min_width: None,
                max_width: None,
                min_height: Some(px(100)),
                max_height: Some(px(100)),
                item: FlexItem::default(),
                text_fit: None,
                lift: false,
            },
            VisualStyle::default(),
            vec![sidebar, pane],
        );
        // 39 chars * 10px = 390px of content in a 200px row.
        let r = LayoutEngine::new()
            .layout(&root, px(200), &MockMeasure { char_width: px(10) })
            .unwrap();
        let sidebar = r.boxes.iter().find(|b| b.id == Some("sidebar")).unwrap();
        let pane = r.boxes.iter().find(|b| b.id == Some("pane")).unwrap();
        let scroller = r.boxes.iter().find(|b| b.id == Some("scroller")).unwrap();
        // The fixed sidebar keeps its width; the pane takes exactly the rest.
        assert_eq!(sidebar.rect.width, px(80));
        assert_eq!(pane.rect.x, px(80));
        assert_eq!(pane.rect.width, px(120));
        // The scroll viewport fills the pane (block fill-available), it does
        // not collapse to its measured 0 nor balloon to its 390px content.
        assert_eq!(scroller.rect.width, px(120));
    }

    /// A box's effective opacity is its own times its ancestors': a half-opaque text inside a
    /// half-opaque stack ends at a quarter, its parent at a half, a sibling outside at full.
    #[test]
    fn opacity_multiplies_down_the_tree() {
        let half = || VisualStyle { opacity: Some(Fraction(128)), ..VisualStyle::default() };
        let faded_text = match txt("inner") {
            LayoutNode::Text(t, _) => LayoutNode::Text(t, half()),
            other => other,
        };
        let faded =
            LayoutNode::Stack(nexus_layout_types::Stack::default(), half(), vec![faded_text]);
        let root = s_col(vec![faded, txt("outside")]);
        let r =
            LayoutEngine::new().layout(&root, px(800), &MockMeasure { char_width: px(8) }).unwrap();
        let opacity: Vec<u8> = r.boxes.iter().map(|b| b.opacity).collect();
        // Pre-order: the root, the faded stack, its text, the outside text.
        assert_eq!(opacity, vec![255, 128, 64, 255]);
    }

    /// The measurement cache: twelve nested rows, each growing its one child. Every level
    /// measures its child at its natural width, then again at the width it grows to, and the
    /// placing pass asks the same again — 49 measurements of the one text without the cache
    /// (four per level), 14 with it (about one per level, as the widths differ per level).
    #[test]
    fn a_deep_tree_measures_its_text_a_bounded_number_of_times() {
        struct Counting {
            inner: MockMeasure,
            n: core::cell::Cell<usize>,
        }
        impl MeasureText for Counting {
            fn prepare(&self, c: &TextContent, s: &TextStyle) -> PreparedTextHandle {
                self.n.set(self.n.get() + 1);
                self.inner.prepare(c, s)
            }
            fn measure_width(&self, h: &PreparedTextHandle) -> FxPx {
                self.inner.measure_width(h)
            }
            fn layout_lines(&self, h: &PreparedTextHandle, w: FxPx, m: Option<u32>) -> LineLayout {
                self.inner.layout_lines(h, w, m)
            }
        }
        const LEVELS: usize = 12;
        let mut node = txt("deep");
        for _ in 0..LEVELS {
            match &mut node {
                LayoutNode::Stack(s, _, _) => s.item.flex_grow = 1,
                LayoutNode::Text(t, _) => t.item.flex_grow = 1,
                _ => {}
            }
            node = s_col(vec![node]);
            if let LayoutNode::Stack(s, _, _) = &mut node {
                s.direction = Direction::Row;
            }
        }
        let m = Counting { inner: MockMeasure { char_width: px(8) }, n: core::cell::Cell::new(0) };
        let r = LayoutEngine::new().layout(&node, px(800), &m).unwrap();
        assert_eq!(r.boxes.len(), LEVELS + 1, "the tree laid out");
        assert!(
            m.n.get() <= 2 * LEVELS,
            "the text was measured {} times: the cache should keep it near one per level",
            m.n.get()
        );
    }

    /// A text that needs more lines beside its siblings than it would alone (TASK-0145B P1): the
    /// row is as high as the lines it is placed with, so what follows starts under them — a text
    /// that shares a deficit, one with a zero basis, and one inside a nested column.
    #[test]
    fn a_wrapped_text_in_a_row_has_the_height_it_is_placed_with() {
        /// Ten pixels a character, lines of whole characters, 20 px each.
        struct Wrapping;
        impl MeasureText for Wrapping {
            fn prepare(&self, content: &TextContent, _: &TextStyle) -> PreparedTextHandle {
                PreparedTextHandle(content.as_str().chars().count())
            }
            fn measure_width(&self, handle: &PreparedTextHandle) -> FxPx {
                px(handle.0 as i32 * 10)
            }
            fn layout_lines(&self, h: &PreparedTextHandle, w: FxPx, _: Option<u32>) -> LineLayout {
                let per_line = (w.0 / 10).max(1) as usize;
                let line = |start: usize| {
                    let text_range = start..(start + per_line).min(h.0);
                    let width = px(text_range.len() as i32 * 10);
                    LineMetrics { text_range, width, baseline: px(20), height: px(20) }
                };
                let lines = (0..h.0).step_by(per_line).map(line).collect();
                LineLayout { lines, natural_width: self.measure_width(h) }
            }
        }
        let row = |children: Vec<LayoutNode>| {
            let mut row = s_col(children);
            if let LayoutNode::Stack(s, _, _) = &mut row {
                (s.direction, s.gap, s.padding) = (Direction::Row, px(0), EdgeInsets::all(px(0)));
            }
            row
        };
        let with = |mut node: LayoutNode, basis: Option<i32>, grow: u32, shrink: u32| {
            let item = match &mut node {
                LayoutNode::Text(t, _) => &mut t.item,
                LayoutNode::Stack(s, _, _) => &mut s.item,
                _ => return node,
            };
            (item.flex_basis, item.flex_grow, item.flex_shrink) = (basis.map(px), grow, shrink);
            node
        };
        // 180 px, beside 20 px that stay, or sharing the row in halves.
        let long = "eighteen letters!!";
        let (icon, half) = (|| with(txt("ab"), None, 0, 0), |s: &str| with(txt(s), Some(0), 1, 1));
        // The row gets 184 of the page's 200 px; the long text's index among the boxes, and its
        // width beside the others: two lines in each, where alone it would be one.
        let rows = [
            ("deficit", row(vec![icon(), with(txt(long), None, 0, 1)]), 3, 164, 40),
            ("basis", row(vec![half(long), half("a")]), 2, 92, 40),
            // The column's own padding is around the lines.
            ("nested", row(vec![icon(), with(s_col(vec![txt(long)]), None, 1, 1)]), 4, 140, 56),
        ];
        for (name, node, text, width, height) in rows {
            let page = s_col(vec![node, txt("after")]);
            let r = LayoutEngine::new().layout(&page, px(200), &Wrapping).unwrap();
            let (laid, after) = (r.boxes[text].rect, r.boxes.last().unwrap().rect);
            assert_eq!((laid.width.0, laid.height.0), (width, 40), "{name}: two lines");
            assert_eq!(r.boxes[1].rect.height.0, height, "{name}: the row holds them");
            assert_eq!(after.y.0, 8 + height + 4, "{name}: what follows starts under them");
        }
    }
}
