// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

use crate::node::TextContent;
use crate::text::TextStyle;
use crate::types::FxPx;
use alloc::vec::Vec;
use core::ops::Range;

// ─── Prepared text handle ───

/// Opaque handle to a prepared text: valid for one layout pass, meaningless in the next.
/// What it names is the measure's own; the product's is `nexus_text_baked::PreparedTexts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PreparedTextHandle(pub usize);

// ─── Line layout ───

/// Result of line-breaking prepared text for a specific width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineLayout {
    pub lines: Vec<LineMetrics>,
    pub natural_width: FxPx,
}

/// Metrics for a single wrapped line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMetrics {
    /// BYTE range into the original text: what the line draws, without the gap it broke at. The
    /// end may lie past the text (`usize::MAX`) when the measure does not know its length.
    pub text_range: Range<usize>,
    /// Measured width of this line.
    pub width: FxPx,
    /// Baseline offset from line top.
    pub baseline: FxPx,
    /// Total line height (ascent + descent + line gap).
    pub height: FxPx,
}

// ─── Measurement callback trait ───

/// The layout engine calls this trait to measure text.
///
/// The product's implementation is the prepared-text store in `nexus-text-baked`; tests bring
/// their own. This trait is defined here (in `nexus-layout-types`) so the
/// layout engine crate (`nexus-layout`) can call it without depending on
/// the faces.
pub trait MeasureText {
    /// Names `content` in `style`. A text the measure prepared before the pass is looked up.
    /// Returns an opaque handle valid for the lifetime of the layout pass.
    fn prepare(&self, content: &TextContent, style: &TextStyle) -> PreparedTextHandle;

    /// Measure the natural advance width of prepared text (no wrapping).
    fn measure_width(&self, handle: &PreparedTextHandle) -> FxPx;

    /// Breaks prepared text into lines for a given width.
    ///
    /// `max_lines`: if set, at most this many lines; when text remains, the last one runs to the
    /// end of the text and the painter cuts it.
    fn layout_lines(
        &self,
        handle: &PreparedTextHandle,
        width: FxPx,
        max_lines: Option<u32>,
    ) -> LineLayout;

    /// The size of the block [`Self::layout_lines`] would give: the widest line (`width` when
    /// there is none) and the lines' heights together. The engine asks for nothing else, several
    /// times for a text in one pass, so a measure that can answer without the list says so here.
    fn lines_size(
        &self,
        handle: &PreparedTextHandle,
        width: FxPx,
        max_lines: Option<u32>,
    ) -> (FxPx, FxPx) {
        let laid = self.layout_lines(handle, width, max_lines);
        (
            laid.lines.iter().map(|line| line.width).max().unwrap_or(width),
            laid.lines.iter().fold(FxPx::ZERO, |sum, line| sum + line.height),
        )
    }
}
