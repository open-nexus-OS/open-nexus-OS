// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What windowd and an app say to each other about a window's size (ADR-0119): windowd
//! asks for ONE size at a time (`OP_SURFACE_RECT`), the app answers with a present that commits
//! another geometry of its surface (`OP_SURFACE_RESIZE`) or with a new surface's first present.
//! The size that comes meanwhile is stored nowhere: it is read from the window's frame when the
//! answer is in, so the latest wins. Beside it the room a dragged window's new buffer gets and
//! gives back. Pure: the runtime sends what this decides (`compositor/runtime/live_resize.rs`).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `resize_talk_tests.rs` (both kinds of app, a whole drag)
//! ADR: docs/adr/0119-a-window-is-resized-by-a-conversation-the-frame-follows-the-pointer-the-app-answers-the-latest-size.md
//!
//! INVARIANTS: one ask is under way per window; no clock and no retry: an app that never answers
//! is asked once; an ask is sent only for a surface that has presented, or after its create was
//! refused.

use crate::window_size::{self, Size};
use nexus_display_proto::client_surface::RECT_REMAKE;

/// One `OP_SURFACE_RECT` as it is sent: the content size, the rows the surface keeps clear at its
/// top, the `RECT_*` flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ask {
    pub w: u16,
    pub h: u16,
    pub inset: u16,
    pub flags: u16,
}

impl Ask {
    fn same_geometry(&self, other: &Self) -> bool {
        (self.w, self.h, self.inset) == (other.w, other.h, other.inset)
    }
}

/// What a want comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Send(Ask),
    Nothing,
}

/// A window as its resize sees it now.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    /// On the screen. A hidden or minimized window is not asked; showing it wants again.
    pub shown: bool,
    /// Its edge is under the pointer.
    pub dragged: bool,
    pub frame: Size,
    pub inset: u32,
    /// The surface it shows of its app: `(width, height, rows)`. `None`: none has presented yet.
    pub surface: Option<(u16, u16, u16)>,
    /// That surface's buffer: `(width, rows)`.
    pub buffer: Option<(u16, u16)>,
}

/// How an app answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A present committed another geometry inside the surface's buffer.
    InPlace,
    /// A new surface presented for the first time.
    Remade,
}

/// What one drag came to: the frames applied, the app's answers by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragCounts {
    pub steps: u32,
    pub in_place: u32,
    pub remade: u32,
}

impl DragCounts {
    #[must_use]
    pub const fn answers(&self) -> u32 {
        self.in_place.saturating_add(self.remade)
    }
}

/// The conversation with one window's app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResizeTalk {
    under_way: Option<Ask>,
    /// The last ask sent. A frame still equal to it after its answer is not asked for again, or
    /// an app that keeps a size of its own would be asked at the frame rate.
    last: Option<Ask>,
    /// The inset the app holds: its last answered ask's (0 with the window's first rect).
    inset: u16,
    /// The frame changed while the app could not be asked: no surface, hidden, a full outbox.
    unasked: bool,
    /// The app's create was refused: it has no surface, and the next want asks it for one.
    refused: bool,
    /// A drag ended: a buffer larger than its class goes back once the size is settled.
    room_owed: bool,
    /// The buffer asked of gpud holds room: what the surface itself needs, for a refusal.
    fit: Option<(u16, u16)>,
    counts: DragCounts,
}

impl ResizeTalk {
    /// The window's app is to have the size of its frame. `Send`: the ask to send now, under way
    /// from here on.
    pub fn wants(&mut self, w: &Window) -> Step {
        if !w.shown {
            let has = w.surface.map(|(width, height, _)| (u32::from(width), u32::from(height)));
            self.unasked |= has != Some(w.frame);
            return Step::Nothing;
        }
        let px = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
        let room = |(width, _, rows)| {
            w.buffer.is_some_and(|b| window_size::oversized(b, (width, rows))) && !w.dragged
        };
        let flags = if self.room_owed && w.surface.is_some_and(room) { RECT_REMAKE } else { 0 };
        let now = Ask { w: px(w.frame.0), h: px(w.frame.1), inset: px(w.inset), flags };
        let step = self.want(now, w.surface.map(|(width, height, _)| (width, height)));
        // The room is judged once per drag, when the size is settled: given back or not there.
        let settled = self.under_way.is_none() && w.surface.is_some() && !w.dragged;
        if settled || matches!(step, Step::Send(a) if a.flags & RECT_REMAKE != 0) {
            self.room_owed = false;
        }
        step
    }

    /// The rule: nothing while an ask is under way; else `now` when the surface differs from it
    /// and it was not asked already. `RECT_REMAKE` in `now` goes out only once the size itself is
    /// settled (before, the ask is for the size alone) — and holds no other size up: it names the
    /// size the app has, so an app that does not know the flag has nothing to answer.
    pub fn want(&mut self, now: Ask, surface: Option<(u16, u16)>) -> Step {
        let room_only = |a: &Ask| a.flags & RECT_REMAKE != 0 && !a.same_geometry(&now);
        if self.under_way.is_some_and(|a| !room_only(&a)) {
            return Step::Nothing;
        }
        let ask = match surface {
            None if !self.refused => {
                self.unasked = true;
                return Step::Nothing;
            }
            None => Ask { flags: 0, ..now },
            Some(size) => {
                self.unasked = false;
                let fits = size == (now.w, now.h) && self.inset == now.inset;
                let settled = fits || self.last.is_some_and(|l| l.same_geometry(&now));
                match (settled, now.flags) {
                    (true, 0) => return Step::Nothing,
                    (true, _) => now,
                    (false, _) => Ask { flags: 0, ..now },
                }
            }
        };
        self.refused = false;
        // A remake another size overtook is owed again, unless that size's surface is made anew.
        self.room_owed |= self.under_way.replace(ask).is_some();
        self.last = Some(ask);
        Step::Send(ask)
    }

    /// The app answered, with whatever size: what was asked is no longer under way. Returns
    /// whether something was asked or waited to be: then the window wants again.
    pub fn answered(&mut self, how: Answer) -> bool {
        let waited = core::mem::take(&mut self.unasked);
        self.refused = false;
        let Some(ask) = self.under_way.take() else { return waited };
        self.inset = ask.inset;
        let n = match how {
            Answer::InPlace => &mut self.counts.in_place,
            Answer::Remade => &mut self.counts.remade,
        };
        *n = n.saturating_add(1);
        true
    }

    /// The ask did not leave (the client's outbox took no more): the next want asks again, at the
    /// latest the one of the app's next present ([`Self::waits`]).
    pub fn unsent(&mut self) {
        // The send that failed closed the window of a dead client: the talk is another's now.
        let Some(ask) = self.under_way.take() else { return };
        self.room_owed |= ask.flags & RECT_REMAKE != 0;
        self.last = None;
        self.unasked = true;
    }

    /// Whether a size waits to be asked for and nothing is under way: any present of the app is
    /// the occasion.
    #[must_use]
    pub const fn waits(&self) -> bool {
        self.under_way.is_none() && self.unasked
    }

    /// The app's create was refused. It is not asked at once (no memory for its buffer would be
    /// asked for at the frame rate): the next want asks it.
    pub fn create_refused(&mut self) {
        // An app that creates again by itself (without a store) is told the frame then.
        self.unasked |= self.under_way.take().is_some();
        self.fit = None;
        self.refused = true;
    }

    /// The slot holds another window, or none.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether the window's frame is ahead of its app: a create that arrives now takes the frame
    /// as it is, never the other way round.
    #[must_use]
    pub const fn open(&self) -> bool {
        self.under_way.is_some() || self.unasked
    }

    /// The window's edge was taken.
    pub fn drag_begins(&mut self) {
        self.counts = DragCounts::default();
    }

    /// The pointer moved the frame.
    pub fn drag_step(&mut self) {
        self.counts.steps = self.counts.steps.saturating_add(1);
    }

    /// The edge was let go: what the drag came to. The room is owed back.
    pub fn drag_ends(&mut self) -> DragCounts {
        self.room_owed = true;
        self.counts
    }

    /// The buffer to ask gpud for, for a create of `(width, height, rows)`: the surface's own
    /// size, or — while the window is dragged — the room of every size the drag can reach
    /// (`reach`: the largest frame).
    pub fn buffer_size(&mut self, create: (u16, u16, u16), reach: Option<Size>) -> (u16, u16) {
        let own = (create.0, create.2);
        let asked = reach.map_or(own, |r| window_size::drag_reserve(create, r));
        self.fit = (asked != own).then_some(own);
        asked
    }

    /// gpud refused the buffer: the size to ask once more, when what it refused held room.
    pub fn buffer_refused(&mut self) -> Option<(u16, u16)> {
        self.fit.take()
    }
}

/// The window whose edge is under the pointer, and what the drag began with (`G`).
#[derive(Clone, Copy, Debug)]
pub struct Drag<G> {
    /// The window's slot.
    pub slot: usize,
    pub grab: G,
}

/// The window of `slot` is gone: a drag of its edge ends with it, or the slot's next window would
/// follow the pointer. Returns whether there was one.
pub fn end_drag_of<G>(drag: &mut Option<Drag<G>>, slot: usize) -> bool {
    drag.take_if(|d| d.slot == slot).is_some()
}

#[cfg(test)]
#[path = "resize_talk_tests.rs"]
mod tests;
