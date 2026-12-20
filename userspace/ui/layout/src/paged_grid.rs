// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the MEASURED paged grid (`Grid.cells`, `.cells(w, h)` in the DSL — design artifacts,
//! launcher §11: "columns and rows are measured, not set"). The grid takes the box its parent
//! gives it and fits `max(2, ⌊W/w⌋)` columns × `max(1, ⌊H/h⌋)` rows a page — never more rows
//! than the measured row height fits — and lays the cells out page by page, the pages side by
//! side along X: cell `i` lands on page `i / per`. Every page fills from its top-left corner:
//! the rows start at its top, the cells of a row at its first column (operator 2026-12-19: one
//! row of five apps sits at the top left, never in the middle of the page).
//! A page exists only if a cell lies on it, so the content reaches exactly `pages × W`.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (`paged_cells`), engine_tests (placement)
//! ADR: docs/rfcs/RFC-0109-surface-layers-the-app-scrolls-and-hovers-the-compositor-composes.md

use crate::boxes::{LayoutBox, PlaceCtx};
use crate::constraints::child_constraints;
use crate::engine::{LayoutConstraints, LayoutEngine};
use crate::error::LayoutError;
use alloc::vec::Vec;
use nexus_layout_types::{FxPx, LayoutNode, MeasureText, Rect};

/// The page arithmetic of a measured grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PagedCells {
    /// Columns a page holds (at least 2).
    pub cols: usize,
    /// Rows a page holds (at least 1).
    pub rows: usize,
    /// Cells a page holds: `cols × rows`.
    pub per: usize,
    /// Pages the cells fill (at least 1 — an empty list still has its page).
    pub pages: usize,
}

/// The page arithmetic of `n` cells in a `width × height` box with cells of `cell` (the design's
/// pitch, `tile + 56 × tile + 66`), rows `row_h` tall and `row_gap` apart (launcher §11):
/// `cols = max(2, ⌊W / cell_w⌋)`, `rows = max(1, ⌊H / cell_h⌋)` but never more rows than
/// `(H + row_gap) / (row_h + row_gap)` — the real pitch — so a page never overflows its height.
/// A zero or negative box or cell degrades to 2 × 1 (no division by zero, never a zero page).
#[must_use]
pub fn paged_cells(
    width: FxPx,
    height: FxPx,
    cell: (FxPx, FxPx),
    row_h: FxPx,
    row_gap: FxPx,
    n: usize,
) -> PagedCells {
    let fit = |space: i32, pitch: i32| if pitch > 0 { space.max(0) / pitch } else { 0 };
    let cols = fit(width.0, cell.0 .0).max(2) as usize;
    let by_cell = fit(height.0, cell.1 .0).max(1);
    let by_row = fit(height.0 + row_gap.0, row_h.0 + row_gap.0).max(1);
    let rows = by_cell.min(by_row).max(1) as usize;
    let per = cols * rows;
    PagedCells { cols, rows, per, pages: n.div_ceil(per).max(1) }
}

/// Where a measured grid places its cells: its content box, the scroll it moves with, the clip
/// and context its cells inherit.
pub(crate) struct CellsBox {
    pub(crate) x: FxPx,
    pub(crate) y: FxPx,
    pub(crate) width: FxPx,
    pub(crate) height: FxPx,
    pub(crate) scroll: (FxPx, FxPx),
    pub(crate) clip: Option<Rect>,
    pub(crate) ctx: PlaceCtx,
}

impl LayoutEngine {
    /// The height a measured grid's row takes: its tallest cell at the column width (the cells
    /// of a launcher are one tile each — uniform rows).
    pub(crate) fn cells_row_height(
        &self,
        children: &[LayoutNode],
        col_width: FxPx,
        constraints: LayoutConstraints,
        depth: usize,
        measure: &dyn MeasureText,
    ) -> Result<FxPx, LayoutError> {
        let mut row_h = FxPx::ZERO;
        for child in children {
            let item = child.item();
            let width = col_width.saturating_sub(item.margin.horizontal());
            let measured = self.measure_node(
                child,
                child_constraints(constraints, *item, width, None),
                depth + 1,
                measure,
            )?;
            row_h = row_h.max(measured.height + item.margin.vertical());
        }
        Ok(row_h)
    }

    /// Places a measured grid's cells page by page (see the module header).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn place_cells(
        &self,
        grid: &nexus_layout_types::Grid,
        cell: (FxPx, FxPx),
        children: &[LayoutNode],
        at: &CellsBox,
        constraints: LayoutConstraints,
        depth: usize,
        measure: &dyn MeasureText,
        node_count: &mut usize,
        boxes: &mut Vec<LayoutBox>,
    ) -> Result<(), LayoutError> {
        let row_gap = grid.row_gap.unwrap_or(grid.gap);
        // The columns first (they set the cell width the rows are measured at).
        let cols = paged_cells(at.width, at.height, cell, FxPx::ZERO, row_gap, 0).cols;
        let col_widths = equal_columns(at.width, cols, grid.gap);
        let col_w = col_widths.first().copied().unwrap_or(FxPx::ZERO);
        let inner = LayoutConstraints::new(at.width, Some(at.height));
        let row_h = self.cells_row_height(children, col_w, inner, depth, measure)?;
        let page = paged_cells(at.width, at.height, cell, row_h, row_gap, children.len());
        for (i, child) in children.iter().enumerate() {
            let (p, j) = (i / page.per, i % page.per);
            let (row, col) = (j / page.cols, j % page.cols);
            let col_x: i32 = col_widths.iter().take(col).map(|w| w.0 + grid.gap.0).sum();
            let item = child.item();
            let width = col_widths[col].saturating_sub(item.margin.horizontal());
            let cell_c = if item.flex_grow > 0 {
                LayoutConstraints::definite(width, None).with_text_px(constraints.text_px)
            } else {
                child_constraints(inner, *item, width, None)
            };
            let x = at.x + FxPx::new(p as i32 * at.width.0 + col_x) - at.scroll.0;
            let y = at.y + FxPx::new(row as i32 * (row_h.0 + row_gap.0)) - at.scroll.1;
            self.place_node(
                child,
                x + item.margin.left,
                y + item.margin.top,
                cell_c,
                depth + 1,
                at.clip,
                at.ctx,
                at.scroll,
                measure,
                node_count,
                boxes,
            )?;
        }
        Ok(())
    }
}

/// `cols` equal columns across `width` with `gap` between them, the remainder pixels to the
/// first columns (the `1fr` split of `place_grid`).
fn equal_columns(width: FxPx, cols: usize, gap: FxPx) -> Vec<FxPx> {
    let cols = cols.max(1);
    let usable = width.saturating_sub(gap * (cols as i32 - 1)).0.max(0);
    let base = usable / cols as i32;
    let mut rem = usable - base * cols as i32;
    (0..cols)
        .map(|_| {
            let extra = i32::from(rem > 0);
            rem -= extra;
            FxPx::new(base + extra)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{equal_columns, paged_cells, PagedCells};
    use crate::engine::LayoutEngine;
    use alloc::vec::Vec;
    use nexus_layout_types::{
        FxPx, Grid, GridTracks, LayoutNode, LineLayout, MeasureText, PreparedTextHandle, Stack,
        TextContent, TextStyle, VisualStyle,
    };

    /// The grids here hold no text.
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

    /// A launcher cell: 88 × 136.
    fn tile() -> LayoutNode {
        let side = |v| Some(FxPx(v));
        let stack = Stack {
            min_width: side(88),
            max_width: side(88),
            min_height: side(136),
            max_height: side(136),
            ..Stack::default()
        };
        LayoutNode::Stack(stack, VisualStyle::default(), Vec::new())
    }

    /// The tiles' rects of a 1232 × 541 measured grid with `n` cells.
    fn placed(n: usize) -> Vec<(i32, i32)> {
        let grid = Grid {
            gap: FxPx(12),
            row_gap: Some(FxPx(20)),
            tracks: GridTracks::Cells(XL.0, XL.1),
            ..Grid::default()
        };
        let root = LayoutNode::Grid(grid, VisualStyle::default(), (0..n).map(|_| tile()).collect());
        let r = LayoutEngine::new()
            .layout_with_viewport(&root, FxPx(1232), Some(FxPx(541)), &NoText)
            .expect("lays out");
        assert_eq!(
            (r.boxes[0].rect.width.0, r.boxes[0].rect.height.0),
            (1232, 541),
            "the box given"
        );
        r.boxes[1..].iter().map(|b| (b.rect.x.0, b.rect.y.0)).collect()
    }

    #[test]
    fn pages_sit_side_by_side_and_fill_from_the_top_left() {
        let tiles = placed(40);
        let (one, two): (Vec<_>, Vec<_>) = tiles.iter().partition(|(x, _)| *x < 1232);
        assert_eq!((one.len(), two.len()), (24, 16));
        // Page one: three rows of 136 + 20 from the top.
        let mut rows: Vec<i32> = one.iter().map(|(_, y)| *y).collect();
        rows.sort_unstable();
        rows.dedup();
        assert_eq!(rows, [0, 156, 312]);
        // Page two holds two rows (16 cells), also from its top.
        let mut rows_two: Vec<i32> = two.iter().map(|(_, y)| *y).collect();
        rows_two.sort_unstable();
        rows_two.dedup();
        assert_eq!(rows_two, [0, 156]);
        assert!(two.iter().all(|(x, _)| *x < 2 * 1232), "no third page");
        // Page two starts at its own left edge, in its first column.
        assert_eq!(two.iter().map(|(x, _)| *x).min(), one.iter().map(|(x, _)| *x + 1232).min());
    }

    #[test]
    fn test_reject_centring_a_short_page() {
        // One row of five apps: at the top, in the first five columns from the left — never
        // moved down into the middle of the page or across it.
        let five = placed(5);
        assert!(five.iter().all(|&(_, y)| y == 0), "{five:?}");
        let xs: Vec<i32> = five.iter().map(|(x, _)| *x).collect();
        let full = placed(8);
        let first_row: Vec<i32> = full.iter().map(|(x, _)| *x).take(5).collect();
        assert_eq!(xs, first_row, "the five sit where a full row's first five sit");
    }

    const XL: (FxPx, FxPx) = (FxPx(144), FxPx(154));

    #[test]
    fn the_board_desktop_fits_eight_by_three_and_pages_by_twenty_four() {
        let p = |n| paged_cells(FxPx(1232), FxPx(541), XL, FxPx(136), FxPx(20), n);
        assert_eq!(p(24), PagedCells { cols: 8, rows: 3, per: 24, pages: 1 });
        assert_eq!(p(25).pages, 2);
        assert_eq!(p(40).pages, 2);
        assert_eq!(p(5).pages, 1, "five apps are one page, never a second empty one");
        assert_eq!(p(0).pages, 1, "an empty list keeps its page");
    }

    #[test]
    fn the_columns_and_rows_follow_the_space() {
        assert_eq!(paged_cells(FxPx(786), FxPx(900), XL, FxPx(136), FxPx(20), 1).cols, 5);
        let phone = paged_cells(FxPx(342), FxPx(600), (FxPx(84), FxPx(112)), FxPx(96), FxPx(16), 1);
        assert_eq!((phone.cols, phone.rows), (4, 5));
        // The real pitch bounds the rows: 154 alone would fit 10 rows in 1540 px, but rows of
        // 140 + 20 fit only 9.
        let tall = paged_cells(FxPx(1232), FxPx(1540), XL, FxPx(140), FxPx(20), 1);
        assert_eq!(tall.rows, 9);
    }

    #[test]
    fn test_reject_a_cells_grid_without_room() {
        for (w, h) in [(0, 0), (-40, 300), (300, -1), (10, 10)] {
            let p = paged_cells(FxPx(w), FxPx(h), XL, FxPx(136), FxPx(20), 7);
            assert_eq!((p.cols, p.rows, p.per, p.pages), (2, 1, 2, 4), "{w}×{h}");
        }
        let zero_cell = paged_cells(FxPx(500), FxPx(500), (FxPx(0), FxPx(0)), FxPx(0), FxPx(0), 3);
        assert_eq!((zero_cell.cols, zero_cell.rows), (2, 1));
    }

    #[test]
    fn equal_columns_split_the_width_with_the_remainder_first() {
        let c = equal_columns(FxPx(1232), 8, FxPx(12));
        assert_eq!(c.iter().map(|w| w.0).sum::<i32>(), 1232 - 7 * 12);
        assert!(c.iter().all(|w| w.0 == 143 || w.0 == 144), "{c:?}");
        assert!(c[0] >= c[7]);
    }
}
