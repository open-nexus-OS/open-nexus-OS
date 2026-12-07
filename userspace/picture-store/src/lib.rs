// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what an app shows of its pictures (RFC-0123 §3, §5) — the one place the three
//! who deal with a picture meet without knowing each other. The DSL's `Image` names a file
//! and gets a number (`intern`); the app's runtime decodes beside the frame and hands in
//! what it got (`set_facts`, `put`); the painter reads a row (`shown_row`). A picture is
//! placed by pure arithmetic (`place`), its needs are planned by pure arithmetic (`plan`),
//! and its rows are composed from whatever pieces are there (`row`) — so a file shows a
//! placeholder at once, its fitted whole when decoded, and sharp tiles as they arrive, with
//! no step that waits for another. One table per process, behind one lock: the UI thread
//! writes it, the row bands read it.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests per module; `tests/fit_is_the_decoders.rs`
//! RFC: docs/rfcs/RFC-0123-pictures-own-decoders-decoded-to-the-size-shown-beside-the-ui-thread.md

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod place;
pub mod plan;
pub mod row;
pub mod table;

use nexus_sync::SpinLock;

pub use place::{actual_zoom, clamp_pan, fitted, place, Fit, Placement, View, ZOOM_FITTED};
pub use plan::{needs, Ask, Need, Window, TILE};
pub use row::{Piece, Pixels};
pub use table::{Facts, Phase, Snapshot, Table};

static TABLE: SpinLock<Table> = SpinLock::new(Table::new());

/// Runs `f` on the process's table. Held briefly: `f` computes nothing and waits for nothing.
pub fn with<R>(f: impl FnOnce(&mut Table) -> R) -> R {
    f(&mut TABLE.lock())
}

/// The number of the picture at `path` (`0`: the table is full of shown pictures).
#[must_use]
pub fn intern(path: &str) -> u32 {
    with(|table| table.intern(path)).unwrap_or(0)
}

/// What a picture shows in its box on one row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Span {
    /// The columns of the box that were written, `[x0, x1)`.
    pub x0: u32,
    pub x1: u32,
    /// Whether every pixel written is opaque.
    pub opaque: bool,
}

/// Row `y` of the box `view` (columns `[x0, x1)` of it) showing picture `id`: the picture's
/// pixels land in `out` (4 bytes a column from `x0`, premultiplied BGRA) where the picture
/// lies, and the answer says where that is. `None`: the picture has nothing to show there.
#[must_use]
pub fn shown_row(
    id: u32,
    view: View,
    y: u32,
    (x0, x1): (u32, u32),
    out: &mut [u8],
) -> Option<Span> {
    // The lock is held for the snapshot alone; the row is composed outside it.
    let snapshot = with(|table| table.snapshot(id))?;
    let facts = snapshot.facts?;
    let natural = (facts.width, facts.height);
    let placed = place(natural, view, snapshot.pan);
    let row = u32::try_from(i64::from(y) - i64::from(placed.y)).ok()?;
    let left = i64::from(placed.x);
    let a = (i64::from(x0)).max(left);
    let b = (i64::from(x1)).min(left + i64::from(placed.shown.0));
    if a >= b {
        return None;
    }
    let (first, last) = ((a - left) as u32, (b - left) as u32);
    let at = (a - i64::from(x0)) as usize * 4;
    let out = out.get_mut(at..at + (last - first) as usize * 4)?;
    row::compose(snapshot.pieces(), natural, placed.shown, row, (first, last), out)
        .then_some(Span { x0: a as u32, x1: b as u32, opaque: !facts.alpha })
}
