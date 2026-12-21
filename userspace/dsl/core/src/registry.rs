// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The frontend's knowledge of the platform surface: widget kinds, the
//! modifier catalog (with field classes), interaction triggers, and the
//! read-only device environment.
//!
//! **SSOT note:** these const tables are the single source the checker, the
//! lowering pass, the runtime's widget registry generator, and the
//! `docs/dev/dsl/modifiers.md` catalog table derive from (docs emission via
//! `nx-dsl` — keeping frontend and runtime structurally unable to disagree).

/// Invalidation class of a modifier/property (docs/dev/dsl/ir.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldClass {
    Layout,
    Paint,
    Semantics,
}

/// Argument shape of a modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModArg {
    /// Semantic token name (spacing step, color role, radius, …).
    Token,
    /// Plain integer (e.g. `.grow(1)`, `.truncate(2)`).
    Int,
    /// Boolean flag.
    Bool,
    /// Arbitrary expression (e.g. `.key(user.id)`).
    Expr,
    /// Translatable string (`.label(@t("…"))` or literal).
    Text,
    /// OPTIONAL token: the call may omit it (`.overlay()` / `.overlay(modal)`,
    /// TASK-0074 D1). Arity counts it as 0..=1; the vocabulary check applies
    /// when present.
    OptToken,
}

pub struct ModifierSpec {
    pub name: &'static str,
    pub args: &'static [ModArg],
    pub class: FieldClass,
}

/// The modifier catalog (hybrid utility vocabulary, docs/dev/dsl/modifiers.md).
/// Order is the canonical catalog order; `modId` = index into this table.
pub const MODIFIERS: &[ModifierSpec] = &[
    // -- spacing (layout)
    ModifierSpec { name: "padding", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "paddingX", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "paddingY", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "paddingTop", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "paddingBottom", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "paddingLeading", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "paddingTrailing", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "gap", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "margin", args: &[ModArg::Token], class: FieldClass::Layout },
    // -- sizing (layout)
    ModifierSpec { name: "width", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "height", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "minWidth", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "maxWidth", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "minHeight", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "maxHeight", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "grow", args: &[ModArg::Int], class: FieldClass::Layout },
    ModifierSpec { name: "shrink", args: &[ModArg::Int], class: FieldClass::Layout },
    ModifierSpec { name: "aspect", args: &[ModArg::Int, ModArg::Int], class: FieldClass::Layout },
    // -- layout
    ModifierSpec { name: "align", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "justify", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "direction", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "wrap", args: &[ModArg::Bool], class: FieldClass::Layout },
    ModifierSpec { name: "overflow", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "zIndex", args: &[ModArg::Token], class: FieldClass::Layout },
    // -- color & surface (paint)
    ModifierSpec { name: "bg", args: &[ModArg::Token], class: FieldClass::Paint },
    ModifierSpec { name: "fg", args: &[ModArg::Token], class: FieldClass::Paint },
    ModifierSpec { name: "borderColor", args: &[ModArg::Token], class: FieldClass::Paint },
    ModifierSpec { name: "opacity", args: &[ModArg::Int], class: FieldClass::Paint },
    ModifierSpec { name: "material", args: &[ModArg::Token], class: FieldClass::Paint },
    // -- shape & elevation (paint)
    ModifierSpec { name: "rounded", args: &[ModArg::Token], class: FieldClass::Paint },
    ModifierSpec { name: "border", args: &[ModArg::Token], class: FieldClass::Paint },
    // `.shadow(shadow3, edgeHighlight)`: an elevation and the lit top edge together (a
    // modifier may appear once per node, so the pair is one call).
    ModifierSpec {
        name: "shadow",
        args: &[ModArg::Token, ModArg::OptToken],
        class: FieldClass::Paint,
    },
    // -- typography (layout: metrics affect measurement). `textSize` and `leading` are
    // RETIRED (RFC-0116, `vocab::RETIRED_MODIFIERS`): their rows stay because ids are
    // positional; `.textStyle` (id 58) replaces both.
    ModifierSpec { name: "textSize", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "fontWeight", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "textAlign", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "leading", args: &[ModArg::Token], class: FieldClass::Layout },
    ModifierSpec { name: "truncate", args: &[ModArg::Int], class: FieldClass::Layout },
    // -- interaction
    ModifierSpec { name: "disabled", args: &[ModArg::Bool], class: FieldClass::Paint },
    ModifierSpec { name: "focusable", args: &[ModArg::Bool], class: FieldClass::Semantics },
    ModifierSpec { name: "hitSlop", args: &[ModArg::Token], class: FieldClass::Layout },
    // -- accessibility (semantics)
    ModifierSpec { name: "label", args: &[ModArg::Text], class: FieldClass::Semantics },
    ModifierSpec { name: "role", args: &[ModArg::Token], class: FieldClass::Semantics },
    ModifierSpec { name: "hint", args: &[ModArg::Text], class: FieldClass::Semantics },
    // -- motion (paint)
    ModifierSpec {
        name: "animate",
        args: &[ModArg::Token, ModArg::Expr],
        class: FieldClass::Paint,
    },
    ModifierSpec { name: "transition", args: &[ModArg::Token], class: FieldClass::Paint },
    ModifierSpec { name: "effect", args: &[ModArg::Token, ModArg::Expr], class: FieldClass::Paint },
    // -- identity (layout)
    ModifierSpec { name: "key", args: &[ModArg::Expr], class: FieldClass::Layout },
    // -- scrolling (layout): `.scroll(vertical|horizontal)` marks THIS
    // container as the page's scroll viewport (overflow clipped; the host
    // applies a paint-time offset — pretext: scrolling never re-layouts).
    ModifierSpec { name: "scroll", args: &[ModArg::Token], class: FieldClass::Layout },
    // -- overlay (layout, APPEND-ONLY id): `.overlay()` lifts THIS container
    // OUT OF FLOW as a full-bleed layer over its parent's content (drop-down
    // panels, dialogs — design artifacts: launcher). Anchor inside the layer
    // with ordinary flex (rows/Spacer/justify); paint and hit-testing prefer
    // the layer naturally (later node ids win).
    // TASK-0074 D1: an optional KIND — `.overlay(modal)` (bounded modal stack:
    // hit-testing/focus confined to the topmost modal, ESC/backdrop → `on
    // Dismiss`) or `.overlay(transient)` (a toast-class layer that dismisses
    // itself by `on Dismiss` after `.dismissAfter(ms)`). Bare `.overlay()` is
    // the plain layer it always was.
    ModifierSpec { name: "overlay", args: &[ModArg::OptToken], class: FieldClass::Layout },
    // -- gradient fill (paint, APPEND-ONLY id): `.bgGradient(top, bottom)` —
    // a vertical linear background gradient (the design system's
    // `linear-gradient(to bottom, …)`). Args are EXPRESSIONS evaluating to
    // "#rrggbb"/"#rrggbbaa" strings, so both literals and props work
    // (per-app icon artwork colors ride the manifest → enumerate → props).
    ModifierSpec {
        name: "bgGradient",
        args: &[ModArg::Expr, ModArg::Expr],
        class: FieldClass::Paint,
    },
    // -- text shadow (APPEND-ONLY id 50): RETIRED by RFC-0116 (the token set has no text
    // shadow); the row stays because ids are positional.
    ModifierSpec { name: "textShadow", args: &[ModArg::Token], class: FieldClass::Paint },
    // -- token gradient (paint, APPEND-ONLY id): `.bgFade(top, bottom)` — the
    // same vertical fill as `.bgGradient`, but from two COLOR TOKENS so it
    // re-themes. `.bgGradient` keeps taking raw hex because app-icon artwork
    // colors ride the manifest; both forms are legitimate.
    ModifierSpec {
        name: "bgFade",
        args: &[ModArg::Token, ModArg::Token],
        class: FieldClass::Paint,
    },
    // -- grid tracks (layout, APPEND-ONLY ids): `.columns(n)` turns THIS
    // container into an n-column GRID (the engine's `LayoutNode::Grid`,
    // row-major, n equal 1fr tracks). On a `List(...)` the items become the
    // grid cells — the data-driven launcher/workspace grids
    // (design artifacts: launcher §3.2/§9/§11); the `Grid` widget is the
    // static-content sugar over the same lowering. `.gap()` stays the
    // COLUMN gap; `.rowGap(n)` sets the row gap (same spacing scale, defaults
    // to the column gap).
    ModifierSpec { name: "columns", args: &[ModArg::Int], class: FieldClass::Layout },
    ModifierSpec { name: "rowGap", args: &[ModArg::Int], class: FieldClass::Layout },
    // -- flex base size (layout, APPEND-ONLY id): `.basis(n)` is the child's
    // base size on the parent's MAIN axis, replacing its measured content
    // size in the parent's distribution. `.grow()` alone only shares out the
    // LEFTOVER on top of each child's own width, so a keypad row labelled
    // `AC`/`7`/`8`/`9` never divides evenly — `.basis(0).grow(1)` on every
    // child makes the split exact, and `.basis(gap).grow(2)` spans two tracks
    // (the calculator's double-width `0`). Raw px, like `.width`.
    ModifierSpec { name: "basis", args: &[ModArg::Int], class: FieldClass::Layout },
    // `.textFit(pct, min, max)` — BOX-RELATIVE type (append-only id). THIS
    // container derives one font size from its own content-box height and
    // hands it to its text descendants, like an inherited CSS `font-size`.
    // A ratio, not "as large as fits": the calculator design puts a 23px
    // label in a ~75px key (~30%). Percent + two raw-px clamps.
    ModifierSpec {
        name: "textFit",
        args: &[ModArg::Int, ModArg::Int, ModArg::Int],
        class: FieldClass::Layout,
    },
    // -- transient overlays (layout, APPEND-ONLY id 56, TASK-0074 D5):
    // `.dismissAfter(ms)` on a `.overlay(transient)` container — the HOST's
    // one-shot timer fires the layer's `on Dismiss` after `ms` (the DSL holds
    // no clock; the duration is declared, the timer is the host's). Bounded
    // to 0..=60000 ms at emit.
    ModifierSpec { name: "dismissAfter", args: &[ModArg::Int], class: FieldClass::Layout },
    // -- text focus (semantics, APPEND-ONLY id 57, TASK-0067B): `.autofocus(true)` on a
    // text field — while it is on screen (inside the topmost modal, if one is open) and
    // no field holds focus, the HOST gives it text focus through the same path a tap
    // takes. The shell search's field keeps the keyboard while the search is open.
    ModifierSpec { name: "autofocus", args: &[ModArg::Bool], class: FieldClass::Semantics },
    // -- text style (layout, APPEND-ONLY id 58, RFC-0116): `.textStyle(body)` sets size, line
    // height, weight and tracking together — one of the thirteen styles (`vocab::TEXT_STYLES`);
    // `.fontWeight` is the only override.
    ModifierSpec { name: "textStyle", args: &[ModArg::Token], class: FieldClass::Layout },
    // -- tint wash (paint, APPEND-ONLY id 59, RFC-0116): `.tint(accent)` fills THIS node with
    // a colour role at a wash strength — `fill` 16 % (default), `border` 30 %, `line` 55 % —
    // the only alphas a role takes (a tinted badge, an operator key, a bubble).
    ModifierSpec {
        name: "tint",
        args: &[ModArg::Token, ModArg::OptToken],
        class: FieldClass::Paint,
    },
    // -- tinted hairline (paint, APPEND-ONLY id 60, RFC-0116): `.borderTint(accent)` — a 1 px
    // border in the role at the `border` strength (30 %), the edge of a tinted bubble.
    ModifierSpec { name: "borderTint", args: &[ModArg::Token], class: FieldClass::Paint },
    // -- per-corner radius (paint, APPEND-ONLY id 61): `.corners(lg, lg, sm, lg)` — top-left,
    // top-right, bottom-right, bottom-left (a bubble's tail); radius tokens or raw px.
    ModifierSpec {
        name: "corners",
        args: &[ModArg::Token, ModArg::Token, ModArg::Token, ModArg::Token],
        class: FieldClass::Paint,
    },
    // -- figures (layout, APPEND-ONLY id 62, RFC-0116): `.figures(tabular)` gives a text's digits
    // one width — a count, a clock, a value that changes in place never shifts its neighbours;
    // `.figures(proportional)` undoes a style's tabular figures (`clock`).
    ModifierSpec { name: "figures", args: &[ModArg::Token], class: FieldClass::Layout },
    // -- rotation (paint, APPEND-ONLY id 63, TASK-0354 P10): `.rotate(deg)` — degrees clockwise
    // about the box's centre, an Int expression clamped to -360..=360 at emit; a leaf glyph's own
    // shape only (an `Icon` — NX0416 elsewhere); with `.motion` beside it a change travels.
    ModifierSpec { name: "rotate", args: &[ModArg::Expr], class: FieldClass::Paint },
    // -- geometry motion (paint, APPEND-ONLY id 64, TASK-0354 P10/P12): `.motion(duration, curve)` —
    // THIS node travels to changes of its own place, size, rotation and opacity instead of jumping;
    // the theme's two closed vocabularies (`vocab::MOTION_DURATIONS`, `vocab::MOTION_CURVES`).
    ModifierSpec {
        name: "motion",
        args: &[ModArg::Token, ModArg::Token],
        class: FieldClass::Paint,
    },
    // -- press feel (paint, APPEND-ONLY id 65, TASK-0354 P13): `.press(kind)` — the dip a press
    // gives THIS control by its role (`vocab::PRESS_KINDS`); a declared kind wins over the shape.
    ModifierSpec { name: "press", args: &[ModArg::Token], class: FieldClass::Paint },
    // -- measured paged grid (layout, APPEND-ONLY id 66, design artifacts launcher §11):
    // `.cells(w, h)` on a `.scroll(paged)` container — the layout engine fits
    // `max(2, ⌊W/w⌋)` columns × `max(1, ⌊H/h⌋)` rows a page in the box it is given and lays the
    // items out page by page, side by side; the rows a page holds are centred. Raw px, the
    // design's cell pitch (`tile + 56 × tile + 66`). Not with `.columns` (NX0418).
    ModifierSpec { name: "cells", args: &[ModArg::Int, ModArg::Int], class: FieldClass::Layout },
    // -- lifted piece (paint, APPEND-ONLY id 67, design artifacts: the tablet dock above the
    // launcher's scrim): `.lift(dock)` on a container — its own pixels are composed above the
    // windows with the dock (no fill, no blur) on a desktop-level surface, inert elsewhere. A
    // region root like a blur material (NX0414 both ways). Vocabulary: `dock`.
    ModifierSpec { name: "lift", args: &[ModArg::Token], class: FieldClass::Paint },
];

#[must_use]
pub fn modifier_spec(name: &str) -> Option<(u16, &'static ModifierSpec)> {
    MODIFIERS
        .iter()
        .enumerate()
        .find(|(_, spec)| spec.name == name)
        .map(|(idx, spec)| (idx as u16, spec))
}

/// Interaction triggers handlers may bind (`on Tap -> …`). `PageChange` is
/// container-scoped like `EndReached`: the host's pager (`.scroll(paged)`) fires it BY NAME
/// whenever the track's page or page count changed — a turn, a dot's glide, a filter that
/// shrank the list — with `device.pageIndex`/`device.pageCount` holding the pair, so the store
/// mirrors the track and never counts turns itself.
pub const TRIGGERS: &[&str] = &[
    "Tap",
    "Change",
    "Submit",
    "Focus",
    "Blur",
    "LongPress",
    "EndReached",
    "PageChange",
    // RFC-0086: the compositor's window set moved (an app opened, closed,
    // minimized, restored or took focus) — the shell re-reads the registry
    // so its taskbar/dock markers follow.
    "WindowsChanged",
    // TASK-0074 D3: dismissal of a `.overlay(modal|transient)` layer — ESC,
    // backdrop tap or the transient's timeout. Fired BY NAME on the layer's
    // node by the runtime (`View::dismiss_top`); the handler is the ONE
    // mutation path (the runtime never hides an overlay by itself).
    "Dismiss",
    // TASK-0067B: this app copied or cut text into the clipboard (Ctrl+C/X in one of its
    // fields) — fired BY NAME by the host after clipboardd stored it, so a history the page
    // shows re-reads at once.
    "ClipboardChanged",
    // RFC-0095 (TASK-0068): the capture keys, fired BY NAME on the desktop surface (the
    // shell) when windowd hands it Print (`CaptureOpen`: the screenshot UI), Shift+Print
    // (`CaptureScreen`: save the screen) or Alt+Print (`CaptureWindow`: the focused window).
    "CaptureOpen",
    "CaptureScreen",
    "CaptureWindow",
    // RFC-0095 amendment 2026-12-20: Super+Space, fired BY NAME on the desktop surface like the
    // capture keys — the shell opens its search or closes it again.
    "SearchKey",
    // RFC-0095: the drag gesture. `DragStart` fires on the node under the PRESS once the
    // pointer moved past a small slop with the primary button held (hit-tested at the press
    // point); `DragMove` and `DragEnd` (the release) then reach THAT node wherever the pointer
    // goes. `device.dragX`/`dragY` hold the pointer, `device.dragStartX`/`dragStartY` the
    // press — surface pixels, read by the reducer at dispatch time.
    "DragStart",
    "DragMove",
    "DragEnd",
    // RFC-0123 §5: an `Image` showing a file. `Load` fires on it once the picture's own size
    // is known, `Error` when the file is refused — BY NAME, by the host, beside the frame.
    // The reducer reads `device.pictureWidth`/`pictureHeight`/`pictureActual`; a `Change` on
    // the image says the last of them moved (its box changed size).
    "Load",
    "Error",
];

/// The curated **motion token** vocabulary (docs/dev/ui/foundations/animation.md
/// "Recommended v1 scope"). The token argument of `.animate`/`.transition`/
/// `.effect` validates against exactly this closed set — no free-form CSS
/// keyframes, no `--animate-*` vars. This mirrors the runtime SSOT
/// `animation::MotionToken` (same names, same order); the two are kept in
/// lock-step (the runtime resolves the id, the frontend validates the name).
pub const MOTION_TOKENS: &[&str] = &[
    "snappy",
    "smooth",
    "emphasized",
    "fade",
    "slideUp",
    "fadeScale",
    "wiggle",
    "pulse",
    "slideDown",
    "pushInline",
    "menuIn",
    "pop",
    "swapInline",
    "dropIn",
    "riseIn",
    "slideInline",
];

/// Whether `name` is a valid motion token.
#[must_use]
pub fn is_motion_token(name: &str) -> bool {
    MOTION_TOKENS.contains(&name)
}

/// Read-only device environment fields (docs/dev/dsl/profiles.md) + their
/// value vocabulary where enum-like.
pub const DEVICE_FIELDS: &[(&str, &[&str])] = &[
    ("profile", &["phone", "tablet", "desktop", "tv", "auto", "foldable", "convertible"]),
    ("posture", &["flat", "half_fold", "tent", "book"]),
    ("orientation", &["portrait", "landscape"]),
    ("shellMode", &[]),
    ("sizeClass", &["compact", "regular", "wide"]),
    ("dpiClass", &["low", "normal", "high"]),
    ("input", &["touch", "mouse", "kbd", "remote", "rotary"]),
    // Region axes (RFC-0075/0077 Phase 8b): free-form strings (BCP-47-ish
    // locale tag / keymap layout tag) — no enum vocabulary, like shellMode.
    ("locale", &[]),
    ("keymap", &[]),
    // The active theme mode. Tokens re-theme a tree on their own; this exists
    // for controls that must NAME the mode — an appearance toggle showing the
    // state it is in rather than two buttons for two states.
    ("theme", &["dark", "light"]),
    // TASK-0066: the tile zone a window drag would take if released now (windowd's zone
    // names, "" = none) — the desktop shell draws the preview; apps have no use for it.
    ("tilePreview", &[]),
    // RFC-0095: the drag gesture's pointer and press (surface pixels, Int; 0 outside a drag).
    ("dragX", &[]),
    ("dragY", &[]),
    ("dragStartX", &[]),
    ("dragStartY", &[]),
    // RFC-0123 §5: the picture whose `Load`/`Change` is being dispatched (Int; 0 otherwise) —
    // its own size in pixels, and the zoom (percent of its fitted size) at which one of its
    // pixels is one pixel of the screen.
    ("pictureWidth", &[]),
    ("pictureHeight", &[]),
    ("pictureActual", &[]),
    // The paged track whose `PageChange` is being dispatched (Int; 0 otherwise): the page it
    // rests on (from 0) and how many pages its content fills (at least 1).
    ("pageIndex", &[]),
    ("pageCount", &[]),
    // RFC-0133: the press whose `Tap` or `LongPress` is being dispatched held Ctrl (Int 1|0) —
    // a file manager's Ctrl+click adds to its selection.
    ("pressCtrl", &[]),
    // The appearance (RFC-0083 amendment 2026-12-20), from the presentation push: the accent's
    // palette name ("blue" = the built-in), the app-icon style, the folder colour and the
    // material. Settings names the selection; the `Image` widget draws in the look. The lists
    // are `nexus-theme-tokens`' own (pinned by the runtime's tests).
    (
        "accent",
        &[
            "blue", "violet", "pink", "red", "orange", "green", "teal", "amber", "graphite",
            "crimson",
        ],
    ),
    ("iconStyle", &["default", "dark", "clear", "tinted"]),
    ("folderColor", &["teal", "accent", "violet", "amber", "rose", "graphite"]),
    ("material", &["glass", "solid"]),
];

#[must_use]
pub fn device_field(name: &str) -> Option<&'static [&'static str]> {
    DEVICE_FIELDS.iter().find(|(field, _)| *field == name).map(|(_, values)| *values)
}

// The closed token vocabularies (RFC-0116) and the retired names live in their own module;
// same public API, re-exported here.
mod vocab;
pub use vocab::{
    retired_modifier, retired_token, token_vocabulary, token_vocabulary_at, BLUR_MATERIALS,
    COLOR_MODIFIERS, COLOR_TOKENS, MATERIALS, MOTION_CURVES, MOTION_DURATIONS, PRESS_KINDS, RADII,
    RETIRED_MODIFIERS, RETIRED_TOKENS, SPACING_GRID, SPACING_MODIFIERS, SPACING_TOKENS,
    TEXT_STYLES, TINT_LEVELS, TOKEN_VOCABULARIES,
};
// The `svc.*` service-surface lookup lives in its own module (structure
// ratchet); same public API, re-exported here.
mod svc_surface;
/// The widget catalog (split under the structure ratchet); re-exported so
/// `crate::registry::{WidgetSpec, WIDGETS, widget_spec}` keep their paths.
mod widgets;
pub use svc_surface::SvcLookup;
#[cfg(feature = "std")]
pub(crate) use svc_surface::{app_surface_guard, set_app_surface};
pub use svc_surface::{svc_method, SvcSig, SVC_SURFACE};
pub use widgets::{bind_rule, widget_spec, BindRule, BindValue, WidgetSpec, WIDGETS};
