// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Layout node types (Stack, Grid, Text, TextInput) for TASK-0058/TASK-0059 / RFC-0057/RFC-0058.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Covered by tests/ui_v3b_host/ (the Fraction methods in the unit tests)
//! ADR: docs/adr/0030-layout-engine-deterministic-pretext.md
use crate::border::VisualStyle;
use crate::direction::{Align, Direction, Justify, Overflow, Position, ZIndex};
use crate::text::TextStyle;
use crate::types::{EdgeInsets, FxPx};
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fraction(pub u32);

impl Fraction {
    /// Fully opaque (255).
    pub const OPAQUE: Self = Fraction(255);
    /// Fully transparent (0).
    pub const TRANSPARENT: Self = Fraction(0);

    /// Create a new fraction, clamped to 0..255.
    pub const fn new(value: u32) -> Self {
        Fraction(if value > 255 { 255 } else { value })
    }

    /// Fraction value as u8 (0-255).
    pub const fn as_u8(self) -> u8 {
        (if self.0 > 255 { 255 } else { self.0 }) as u8
    }

    /// Blend factor as (numerator, denominator) for alpha compositing.
    /// Returns (fraction, 256) where 0 = transparent, 256 = opaque.
    /// Used with: `blended = (src * f + dst * (256 - f)) / 256`
    pub const fn blend_factor(self) -> (u32, u32) {
        (if self.0 > 255 { 255 } else { self.0 }, 256)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stack {
    pub id: Option<&'static str>,
    pub direction: Direction,
    pub gap: FxPx,
    pub padding: EdgeInsets,
    pub align: Align,
    pub justify: Justify,
    pub overflow: Overflow,
    pub flex_wrap: bool,
    pub min_width: Option<FxPx>,
    pub max_width: Option<FxPx>,
    pub min_height: Option<FxPx>,
    pub max_height: Option<FxPx>,
    pub item: FlexItem,
    /// `.textFit(pct, min, max)` — see [`TextFit`]. Inherited by the whole
    /// subtree, so nested wrappers do not each need to declare it.
    pub text_fit: Option<TextFit>,
    /// `.lift(dock)` — this container's own pixels are composed above the windows with the dock
    /// (no fill, no blur): a bare piece of the desktop shell (the touch dock's nav row) that stays
    /// over a sheet and the windows like its glass neighbours. A lift root counts as a blur root
    /// for the one-region-per-stack rule (its descendants are nested). Inert off the desktop.
    /// On the container, not in `VisualStyle`: every scene node carries a style, few lift.
    pub lift: bool,
}

/// A grid's tracks: declared columns, or measured cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridTracks {
    /// The declared columns (`1fr` weights), the rows as the content needs.
    Columns(Vec<Fraction>),
    /// `.cells(w, h)` — a MEASURED paged grid (design artifacts, launcher §11): the grid takes
    /// the box it is given and fits `max(2, ⌊W/w⌋)` columns × `max(1, ⌊H/h⌋)` rows a page, the
    /// pages side by side along X. One enum with the columns' `Vec`, so a grid node stays the
    /// size it was (the `Vec`'s niche carries the tag).
    Cells(FxPx, FxPx),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub id: Option<&'static str>,
    pub tracks: GridTracks,
    pub gap: FxPx,
    pub row_gap: Option<FxPx>,
    pub padding: EdgeInsets,
    pub overflow: Overflow,
    pub min_width: Option<FxPx>,
    pub max_width: Option<FxPx>,
    pub min_height: Option<FxPx>,
    pub max_height: Option<FxPx>,
    pub item: FlexItem,
    /// `.textFit(pct, min, max)` — see [`TextFit`].
    pub text_fit: Option<TextFit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spacer {
    pub id: Option<&'static str>,
    pub flex_grow: u32,
    pub min_size: Option<FxPx>,
    pub item: FlexItem,
}

/// `.textFit(pct, min, max)` — BOX-RELATIVE type on a container.
///
/// The container derives one font size from its own content-box HEIGHT and
/// hands it down to its text descendants, exactly like an inherited CSS
/// `font-size`. That is what makes a key label grow with its key instead of
/// with a breakpoint: the whole point of the calculator design is that a
/// 23px label sits in a 75px key — a RATIO (~30%), not "as large as fits".
///
/// Deliberately NOT a text-node modifier. On a `Text` the target would be
/// computed against `constraints.max_height`, which is the PARENT's height
/// while measuring and the text's own line box while placing — 30% of 75 → 23,
/// then 30% of 25 → 7. It oscillates. A container's box is settled before its
/// children are placed, so the target is a constant for the whole subtree.
///
/// Applies only under DEFINITE constraints (a stretched or grown child, i.e.
/// a parent that has already decided this box's size). A hugging container
/// would size itself from the text it is sizing, so there the fit is skipped
/// and `max` is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextFit {
    /// Percent of the container's content-box height.
    pub pct: u32,
    pub min: FxPx,
    pub max: FxPx,
}

impl TextFit {
    /// The target size for a settled content-box height, before the per-text
    /// width step-down.
    #[must_use]
    pub fn target(&self, content_height: FxPx) -> FxPx {
        let raw = content_height.0.saturating_mul(self.pct as i32) / 100;
        FxPx::new(raw.clamp(self.min.0, self.max.0.max(self.min.0)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlexItem {
    pub flex_grow: u32,
    pub flex_shrink: u32,
    pub align_self: Option<Align>,
    pub margin: EdgeInsets,
    pub position: Position,
    pub z_index: ZIndex,
    pub min_width: Option<FxPx>,
    pub max_width: Option<FxPx>,
    /// `.hitSlop(n)` — how far OUTSIDE the painted rect this node still
    /// accepts a tap. Layout is unaffected: the box keeps its size, only the
    /// input rect grows. This is the standard fix for controls that must look
    /// small (a 28px status pill) but be hittable by a finger (44px), and it
    /// is why slop is layout data and not paint data.
    pub hit_slop: FxPx,
    /// `.basis(n)` — the flex BASE SIZE on the parent's main axis, replacing
    /// the child's measured content size in the parent's space distribution.
    ///
    /// Without it `.grow(n)` only splits the LEFTOVER space on top of each
    /// child's own width, so a row of four keys labelled `AC`/`7`/`8`/`9` is
    /// never evenly divided — the `AC` cell stays wider forever. `.basis(0)`
    /// on every child makes the split exact; `.basis(gap).grow(2)` reproduces
    /// a two-track grid span across a gap.
    ///
    /// DELIBERATE DEVIATION FROM CSS: this does NOT change the node's
    /// intrinsic contribution to `measure_stack`, so a hugging ancestor still
    /// hugs its content. Only the parent's distribution reads it.
    pub flex_basis: Option<FxPx>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextContent(pub String);
impl TextContent {
    pub fn new(s: impl Into<String>) -> Self {
        TextContent(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextNode {
    pub id: Option<&'static str>,
    pub content: TextContent,
    pub style: TextStyle,
    pub item: FlexItem,
    pub max_lines: Option<u32>,
    pub min_width: Option<FxPx>,
    pub max_width: Option<FxPx>,
}

/// A text input node with editable content, caret position, and focus state.
/// Behaves like `TextNode` for layout (fixed height based on font_size).
/// Keyboard events are routed to the focused `TextInput` via `windowd` → `inputd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInputNode {
    pub id: Option<&'static str>,
    pub content: TextContent,
    pub cursor_pos: usize,
    pub placeholder: Option<TextContent>,
    pub max_length: Option<u32>,
    pub style: TextStyle,
    pub item: FlexItem,
    pub min_width: Option<FxPx>,
    pub max_width: Option<FxPx>,
    /// Password field (RFC-0075): content arrives pre-masked; the IME layer
    /// disables preedit preview, candidates and learning for this field.
    pub secure: bool,
    /// The placeholder's colour, resolved from the theme by the field's builder (the design's
    /// `labelTertiary`; `labelSecondary` on the lock screen's field). `None`: the painter fades
    /// the content colour's alpha instead.
    pub placeholder_color: Option<crate::Rgba8>,
    /// The caret's colour: the field's tint (the design's caret, `accent` unless tinted). `None`:
    /// the text colour.
    pub caret_color: Option<crate::Rgba8>,
}

impl Default for TextInputNode {
    fn default() -> Self {
        Self {
            id: None,
            content: TextContent::new(""),
            cursor_pos: 0,
            placeholder: None,
            max_length: None,
            style: TextStyle::default(),
            item: FlexItem::default(),
            min_width: None,
            max_width: None,
            secure: false,
            placeholder_color: None,
            caret_color: None,
        }
    }
}

/// The layout tree with VisualStyle on containers and text nodes.
/// VisualStyle is separate from layout properties — paint-only invalidation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutNode {
    Stack(Stack, VisualStyle, Vec<LayoutNode>),
    Grid(Grid, VisualStyle, Vec<LayoutNode>),
    Spacer(Spacer),
    Text(TextNode, VisualStyle),
    TextInput(TextInputNode, VisualStyle),
}

impl Default for FlexItem {
    fn default() -> Self {
        Self {
            flex_grow: 0,
            flex_shrink: 1,
            align_self: None,
            margin: EdgeInsets::zero(),
            position: Position::Relative,
            z_index: 0,
            min_width: None,
            max_width: None,
            hit_slop: FxPx::ZERO,
            flex_basis: None,
        }
    }
}

impl Stack {
    pub fn item(&self) -> &FlexItem {
        &self.item
    }
}

impl Default for Stack {
    fn default() -> Self {
        Self {
            id: None,
            direction: Direction::Column,
            gap: FxPx::ZERO,
            padding: EdgeInsets::zero(),
            align: Align::Start,
            justify: Justify::Start,
            overflow: Overflow::Visible,
            flex_wrap: false,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            item: FlexItem::default(),
            text_fit: None,
            lift: false,
        }
    }
}

impl Grid {
    pub fn item(&self) -> &FlexItem {
        &self.item
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            id: None,
            tracks: GridTracks::Columns(Vec::new()),
            gap: FxPx::ZERO,
            row_gap: None,
            padding: EdgeInsets::zero(),
            overflow: Overflow::Visible,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            item: FlexItem::default(),
            text_fit: None,
        }
    }
}

impl Default for Spacer {
    fn default() -> Self {
        Self { id: None, flex_grow: 1, min_size: None, item: FlexItem::default() }
    }
}

impl Default for TextNode {
    fn default() -> Self {
        Self {
            id: None,
            content: TextContent::new(""),
            style: TextStyle::default(),
            item: FlexItem::default(),
            max_lines: None,
            min_width: None,
            max_width: None,
        }
    }
}

impl LayoutNode {
    /// Adds `top` to this node's own top padding, in place.
    ///
    /// This is how a platform SAFE AREA reaches a page: the compositor tells
    /// the surface how many rows at the top belong to the shell status bar,
    /// and the scene ROOT absorbs them as padding. Two properties make padding
    /// the right instrument, and a wrapper node the wrong one:
    ///
    /// - the container's own box still spans the full height, so the page's
    ///   background/glass keeps reaching y=0 and the translucent bar sits on
    ///   it — only the CONTENT moves down;
    /// - node ids are assigned in pre-order, so an extra node would shift
    ///   every id by one and break handler box-ids, text collection and
    ///   animation keying, all of which walk the tree with their own counters.
    ///
    /// Returns `false` for a leaf root (nothing to pad) so the caller can
    /// report it rather than silently laying out under the bar.
    pub fn inset_top(&mut self, top: FxPx) -> bool {
        match self {
            LayoutNode::Stack(stack, _, _) => {
                stack.padding.top += top;
                true
            }
            LayoutNode::Grid(grid, _, _) => {
                grid.padding.top += top;
                true
            }
            _ => false,
        }
    }

    pub fn id(&self) -> Option<&'static str> {
        match self {
            LayoutNode::Stack(stack, _, _) => stack.id,
            LayoutNode::Grid(grid, _, _) => grid.id,
            LayoutNode::Spacer(spacer) => spacer.id,
            LayoutNode::Text(text, _) => text.id,
            LayoutNode::TextInput(input, _) => input.id,
        }
    }

    pub fn item(&self) -> &FlexItem {
        match self {
            LayoutNode::Stack(stack, _, _) => &stack.item,
            LayoutNode::Grid(grid, _, _) => &grid.item,
            LayoutNode::Spacer(spacer) => &spacer.item,
            LayoutNode::Text(text, _) => &text.item,
            LayoutNode::TextInput(input, _) => &input.item,
        }
    }

    pub fn min_width(&self) -> Option<FxPx> {
        match self {
            LayoutNode::Stack(stack, _, _) => stack.min_width.or(stack.item.min_width),
            LayoutNode::Grid(grid, _, _) => grid.min_width.or(grid.item.min_width),
            LayoutNode::Spacer(spacer) => spacer.min_size.or(spacer.item.min_width),
            LayoutNode::Text(text, _) => text.min_width.or(text.item.min_width),
            LayoutNode::TextInput(input, _) => input.min_width.or(input.item.min_width),
        }
    }

    pub fn max_width(&self) -> Option<FxPx> {
        match self {
            LayoutNode::Stack(stack, _, _) => stack.max_width.or(stack.item.max_width),
            LayoutNode::Grid(grid, _, _) => grid.max_width.or(grid.item.max_width),
            LayoutNode::Spacer(spacer) => spacer.item.max_width,
            LayoutNode::Text(text, _) => text.max_width.or(text.item.max_width),
            LayoutNode::TextInput(input, _) => input.max_width.or(input.item.max_width),
        }
    }
}
