// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: pictures from files in a mounted program — the DSL's `Image { file }`
//! (RFC-0123 §4/§5). A layout's picture boxes (`ShapeKind::Picture`) name pictures of the
//! app's store; here the ones near the screen are asked for (`picture_flow` decides what and
//! when, `pictures/io.rs` talks to vfsd and the compute broker), and what arrives repaints
//! its boxes — the frame never waits for a file or a decode. The page hears of a picture BY
//! NAME on the image's node: `Load` once its own size is known, `Change` when the zoom of
//! one pixel to one moved (its box was resized), `Error` when the file is refused; the
//! reducer reads `device.pictureWidth`/`pictureHeight`/`pictureActual` at that dispatch.
//! A picture shown larger than its box is moved inside it by a drag no handler took.
//!
//! What is decoded is this app's memory: past [`BUDGET_BYTES`], and at a memory pressure
//! level, pictures no layout shows are given back first, then the tiles of the ones shown.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal (the triggers and device fields are the DSL's contract,
//!   `docs/dev/dsl/widgets.md`)
//! TEST_COVERAGE: `picture_flow_tests.rs`, `userspace/dsl/runtime/tests/image_file.rs` (host);
//!   board `images: open` / `images: pieces` / `images: purge`

use alloc::vec::Vec;
use core::sync::atomic::{AtomicI32, Ordering};

use nexus_layout_types::ShapeKind;
use picture_store::{actual_zoom, clamp_pan, place, Fit, Phase, View};

use super::*;

mod io;

/// Decoded pixels an app keeps; past it, what no layout shows goes first.
const BUDGET_BYTES: usize = 96 << 20;

/// The picture whose trigger is being dispatched: width, height, the zoom of one to one.
static CELL: [AtomicI32; 3] = [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)];

fn set_cell(cell: (i32, i32, i32)) {
    for (slot, value) in CELL.iter().zip([cell.0, cell.1, cell.2]) {
        slot.store(value, Ordering::Relaxed);
    }
}

/// `device.pictureWidth` / `pictureHeight` / `pictureActual` for the dispatch that runs.
pub(super) fn current() -> (i32, i32, i32) {
    (
        CELL[0].load(Ordering::Relaxed),
        CELL[1].load(Ordering::Relaxed),
        CELL[2].load(Ordering::Relaxed),
    )
}

/// What a box was told of its picture: `(box, picture, the zoom of one to one; 0: refused)`.
type Told = (usize, u32, u16);

/// The app's pictures from files.
pub(super) struct Pictures {
    io: io::Io,
    told: Vec<Told>,
    /// The layout or a scroll offset changed since the pictures were last looked at.
    pub(super) stale: bool,
    /// When the page is owed a trigger (`0`: it is not) — the loop's timer wakes for it.
    tell_at: u64,
    /// The drag that moves a picture: the press's time, the picture, its box, its pan then.
    pan: Option<(u64, u32, usize, (i32, i32))>,
}

impl Pictures {
    pub(super) fn new() -> Self {
        Self { io: io::Io::new(), told: Vec::new(), stale: true, tell_at: 0, pan: None }
    }
}

/// A memory pressure level: decoded pictures are what an app can rebuild. Above normal,
/// the tiles go and every picture no layout shows; the bases on the screen stay.
pub(super) fn purge(app: Option<&mut DslApp>, level: u8) {
    if level == nexus_abi::syscall::memory::MEM_PRESSURE_NORMAL {
        return;
    }
    let Some(app) = app else { return };
    let flow = &app.pictures.io.flow;
    let freed = picture_store::with(|table| {
        let before = table.bytes();
        for id in table.by_age() {
            table.drop_tiles(id);
        }
        let tiles = before - table.bytes();
        tiles + table.trim(0, &|id| flow.shows(id))
    });
    if freed != 0 {
        // The tiles of a picture still zoomed into are asked for again when it moves.
        raw_marker(&alloc::format!("images: purge (level={level} freed_kb={})", freed / 1024));
        app.pending.whole();
    }
}

impl DslApp {
    fn picture_view(b: &nexus_layout::LayoutBox) -> Option<(u32, View)> {
        let ShapeKind::Picture { id, cover, zoom } = b.visual.shape else { return None };
        let (w, h) = (b.rect.width.0, b.rect.height.0);
        let fit = if cover { Fit::Cover } else { Fit::Contain };
        (id != 0 && w > 0 && h > 0)
            .then_some((id, View { box_w: w as u32, box_h: h as u32, fit, zoom }))
    }

    /// The layout's pictures near the screen are asked for — called with each present, and
    /// does nothing unless the layout or a scroll offset changed. No dispatch runs here.
    pub(super) fn pictures_look(&mut self) {
        if !core::mem::take(&mut self.pictures.stale) {
            return;
        }
        let (w, h) = (self.w as i32, self.h as i32);
        let mut shown: Vec<(bool, u32, View)> = Vec::new();
        for b in &self.layout.boxes {
            let Some((id, view)) = Self::picture_view(b) else { continue };
            let (x, y) = self.on_surface(b);
            let (bw, bh) = (view.box_w as i32, view.box_h as i32);
            // A screen above and below: what the next scroll step shows is on its way.
            if x + bw <= 0 || x >= w || y + bh <= -h || y >= 2 * h {
                continue;
            }
            shown.push((y + bh <= 0 || y >= h, id, view));
        }
        if shown.is_empty() && self.pictures.io.flow.idle() && self.pictures.told.is_empty() {
            return;
        }
        shown.sort_by_key(|(off_screen, ..)| *off_screen);
        let wants: Vec<(u32, View)> = shown.iter().map(|(_, id, view)| (*id, *view)).collect();
        let (now, mut acts) = (nsec_now(), Vec::new());
        picture_store::with(|table| {
            self.pictures.io.flow.survey(&wants, now, table, &mut acts);
            // What the next build names is the next layout's.
            table.next_round();
        });
        self.pictures.io.run(acts);
        if self.pictures.tell_at == 0 && !self.picture_news().1.is_empty() {
            self.pictures.tell_at = now.max(1);
        }
    }

    /// What every picture box would be told now, and the triggers that are owed for it.
    fn picture_news(&self) -> (Vec<Told>, Vec<(usize, &'static str, (i32, i32, i32))>) {
        let (mut told, mut owed) = (Vec::new(), Vec::new());
        for b in &self.layout.boxes {
            let Some((id, view)) = Self::picture_view(b) else { continue };
            let (phase, facts) = picture_store::with(|t| (t.phase(id), t.facts(id)));
            let (actual, cell) = match (phase, facts) {
                (Some(Phase::Failed(_)), _) => (0, (0, 0, 0)),
                (_, Some(f)) => {
                    let actual = actual_zoom((f.width, f.height), view).max(1);
                    (actual, (f.width as i32, f.height as i32, i32::from(actual)))
                }
                _ => continue,
            };
            let before =
                self.pictures.told.iter().find(|t| t.0 == b.node_id && t.1 == id).map(|t| t.2);
            match before {
                Some(was) if was == actual => {}
                Some(_) if actual != 0 => owed.push((b.node_id, "Change", cell)),
                _ if actual == 0 => owed.push((b.node_id, "Error", cell)),
                _ => owed.push((b.node_id, "Load", cell)),
            }
            told.push((b.node_id, id, actual));
        }
        (told, owed)
    }

    /// Fires the triggers owed. `true` when the model changed.
    fn pictures_tell(&mut self) -> bool {
        self.pictures.tell_at = 0;
        let (told, owed) = self.picture_news();
        self.pictures.told = told;
        let mut changed = false;
        for (node, trigger, cell) in owed {
            set_cell(cell);
            changed |= self.dispatched(|app| {
                let damage = app.dispatch(node, trigger);
                app.settle(damage)
            });
        }
        set_cell((0, 0, 0));
        changed
    }

    /// The loop woke for something that is no event: its timer (`fired`), or the jobs
    /// endpoint. Reads what arrived, repaints the boxes it is for, tells the page. `false`:
    /// a wake for nothing.
    pub(super) fn woke(&mut self, fired: bool) -> bool {
        // A service's reply resumes the effect plan that asked (`probe/calls.rs`).
        // The stack's link and lease events (`probe/net.rs`) and the radio's record
        // (`probe/net/wlan.rs`); nothing for an app without them.
        let answered = self.calls_woke() | self.net_woke() | self.wlan_woke();
        let (mut arrived, mut known) = (Vec::new(), false);
        let heard = self.pictures.io.drain(&mut arrived, &mut known);
        if !fired && !heard {
            return answered;
        }
        if fired {
            self.timer_fired();
            let (now, mut acts) = (nsec_now(), Vec::new());
            picture_store::with(|table| self.pictures.io.flow.tick(now, table, &mut acts));
            self.pictures.io.run(acts);
        }
        if !arrived.is_empty() {
            let size = (self.w, self.layout_bottom().max(0) as u32);
            for b in &self.layout.boxes {
                if Self::picture_view(b).is_some_and(|(id, _)| arrived.contains(&id)) {
                    let (x, y) = (b.rect.x.0, b.rect.y.0);
                    self.pending.add((x, y, x + b.rect.width.0, y + b.rect.height.0), size);
                }
            }
            let flow = &self.pictures.io.flow;
            picture_store::with(|table| table.trim(BUDGET_BYTES, &|id| flow.shows(id)));
        }
        if known || self.pictures.tell_at != 0 {
            self.pictures_tell();
        }
        true
    }

    /// When the loop's timer is wanted for a picture: a trigger owed, or a size that rests.
    pub(super) fn pictures_deadline(&self) -> Option<u64> {
        let rest = self.pictures.io.flow.deadline();
        match self.pictures.tell_at {
            0 => rest,
            at => Some(rest.map_or(at, |r| r.min(at))),
        }
    }

    /// A drag no handler took, from `start` (pressed at `t0`) to `now`: a picture shown
    /// larger than its box moves inside it. Its box repaints; the page is not asked. `true`
    /// while this press holds such a picture.
    pub(super) fn picture_pan(&mut self, t0: u64, start: (i32, i32), now: (i32, i32)) -> bool {
        if self.pictures.pan.is_none_or(|(pressed, ..)| pressed != t0) {
            self.pictures.pan = self.layout.boxes.iter().enumerate().find_map(|(at, b)| {
                let (id, view) = Self::picture_view(b)?;
                let (x, y) = self.on_surface(b);
                let inside = (x..x + view.box_w as i32).contains(&start.0)
                    && (y..y + view.box_h as i32).contains(&start.1);
                let (facts, pan) = picture_store::with(|t| (t.facts(id), t.pan(id)));
                let placed = place(facts.map(|f| (f.width, f.height))?, view, pan);
                let larger = placed.shown.0 > view.box_w || placed.shown.1 > view.box_h;
                (inside && larger).then_some((t0, id, at, (-placed.x, -placed.y)))
            });
        }
        let Some((_, id, at, from)) = self.pictures.pan else { return false };
        let Some((view, natural, rect)) = self.layout.boxes.get(at).and_then(|b| {
            let (same, view) = Self::picture_view(b)?;
            let facts = picture_store::with(|t| t.facts(id)).filter(|_| same == id)?;
            Some((view, (facts.width, facts.height), b.rect))
        }) else {
            return false;
        };
        let shown = place(natural, view, None).shown;
        let to = (from.0 - (now.0 - start.0), from.1 - (now.1 - start.1));
        let pan = clamp_pan(shown, view, (to.0.max(0), to.1.max(0)));
        if picture_store::with(|t| t.pan(id)) == Some(pan) {
            return true;
        }
        let mut acts = Vec::new();
        picture_store::with(|table| {
            table.set_pan(id, Some(pan));
            self.pictures.io.flow.moved(id, table, &mut acts);
        });
        self.pictures.io.run(acts);
        self.damage_rect((rect.x.0, rect.y.0, rect.x.0 + rect.width.0, rect.y.0 + rect.height.0));
        true
    }
}
