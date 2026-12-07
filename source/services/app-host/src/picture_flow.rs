// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what app-host asks for a picture, and when (RFC-0123 §4). A layout shows pictures
//! (`ShapeKind::Picture`: a number of the app's picture store, a box, a fit, a zoom); this
//! decides, from what the store holds, what is still owed — the file's bytes, the picture's
//! own size, its whole at the size shown, the tiles of the window seen — and what is no longer
//! wanted. It does no I/O: it names acts ([`Act`]) and hears their answers, so the order of
//! things is tested on the host. Its bounds are the broker's: a few jobs out at once, a few
//! files held as sources, two files read at a time — a folder of pictures queues here, not in
//! the broker.
//!
//! A size that keeps changing (a window being resized, a zoom slider moving) asks for nothing
//! until it has rested for [`SETTLE_NS`]: what is there is shown scaled meanwhile. A window
//! that moves over the picture (a pan) asks at once, and what it left behind is cancelled.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `picture_flow_tests.rs` (host)

extern crate alloc;

use alloc::vec::Vec;

use picture_store::{needs, Ask, Fit, Need, Phase, Table, View, Window, ZOOM_FITTED};

/// Jobs out at the broker at once (its bound per client is higher: a full queue is never an
/// answer here).
pub(crate) const MAX_OUT: usize = 8;
/// Files the broker holds as this app's sources at once (its bound per client).
pub(crate) const MAX_SOURCES: usize = 8;
/// Files being read at once.
pub(crate) const MAX_LOADS: usize = 2;
/// How long a picture's size must rest before it is decoded anew.
pub(crate) const SETTLE_NS: u64 = 120_000_000;

/// The order jobs of one client run in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Class {
    Visible,
    Near,
    Background,
}

/// What a job computes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum What {
    /// The picture's own size and flags.
    Probe,
    /// The window `window` of the picture brought to `scaled` (the whole: all of it).
    Piece { scaled: (u32, u32), window: Window },
}

/// Something to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Act {
    /// Read the picture's file; its bytes become the picture's source at the broker.
    Load {
        id: u32,
    },
    Submit {
        job: u32,
        id: u32,
        what: What,
        class: Class,
    },
    Cancel {
        job: u32,
    },
    /// The broker gives the picture's source back.
    DropSource {
        id: u32,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    None,
    Loading,
    Held,
    Refused,
}

struct Picture {
    id: u32,
    source: Source,
    view: View,
    /// Something may be owed: looked at by the next `pump`.
    due: bool,
    /// When the view has rested (`0`: it is not waiting).
    settle_at: u64,
    seen: bool,
    /// Whether the layout before this one showed it.
    was_seen: bool,
}

struct Out {
    job: u32,
    id: u32,
    what: What,
    cancelled: bool,
}

/// The pictures a layout shows and the jobs out for them.
pub(crate) struct Flow {
    pictures: Vec<Picture>,
    out: Vec<Out>,
    next_job: u32,
}

/// How much of the screen a view takes, to rank two views of one picture.
fn weight(view: View) -> u64 {
    let zoom = u64::from(if view.zoom == 0 { ZOOM_FITTED } else { view.zoom });
    u64::from(view.box_w) * u64::from(view.box_h) * zoom * zoom
}

impl Flow {
    pub(crate) const fn new() -> Self {
        Self { pictures: Vec::new(), out: Vec::new(), next_job: 1 }
    }

    /// Jobs out at the broker.
    pub(crate) fn out(&self) -> usize {
        self.out.len()
    }

    /// Whether nothing is shown and nothing is out.
    pub(crate) fn idle(&self) -> bool {
        self.pictures.is_empty() && self.out.is_empty()
    }

    /// Whether the newest layout shows `id` near the screen.
    pub(crate) fn shows(&self, id: u32) -> bool {
        self.pictures.iter().any(|p| p.id == id && p.seen)
    }

    /// The broker's session is gone: nothing is out any more, and no picture is asked for
    /// again. The pictures that were waiting.
    pub(crate) fn lost(&mut self) -> Vec<u32> {
        self.out.clear();
        for picture in &mut self.pictures {
            (picture.source, picture.due, picture.settle_at) = (Source::Refused, false, 0);
        }
        self.pictures.iter().map(|p| p.id).collect()
    }

    /// The broker ended the session to make room: nothing is out any more and it holds no
    /// file. Every picture keeps what it shows and asks again — its file first — when
    /// something of it is owed. A file on its way is handed to the session opened for it.
    pub(crate) fn gave_way(&mut self) {
        self.out.clear();
        for picture in self.pictures.iter_mut().filter(|p| p.source == Source::Held) {
            (picture.source, picture.due) = (Source::None, true);
        }
    }

    /// The earliest moment a resting view is due (`None`: none rests).
    pub(crate) fn deadline(&self) -> Option<u64> {
        self.pictures.iter().filter(|p| p.settle_at != 0).map(|p| p.settle_at).min()
    }

    /// A layout's picture boxes, the ones on screen first. Of two boxes showing one picture
    /// the larger view is the one decoded for (the other is scaled from it).
    pub(crate) fn survey(
        &mut self,
        shown: &[(u32, View)],
        now: u64,
        table: &Table,
        acts: &mut Vec<Act>,
    ) {
        let mut wants: Vec<(u32, View)> = Vec::new();
        for &(id, view) in shown.iter().filter(|(id, _)| *id != 0) {
            match wants.iter_mut().find(|(have, _)| *have == id) {
                Some((_, held)) if weight(view) > weight(*held) => *held = view,
                Some(_) => {}
                None => wants.push((id, view)),
            }
        }
        for picture in &mut self.pictures {
            (picture.was_seen, picture.seen) = (picture.seen, false);
        }
        for (id, view) in wants {
            let at = match self.pictures.iter().position(|p| p.id == id) {
                Some(at) => at,
                None => {
                    self.pictures.push(Picture {
                        id,
                        source: Source::None,
                        view,
                        due: true,
                        settle_at: 0,
                        seen: true,
                        was_seen: false,
                    });
                    continue;
                }
            };
            // Kept in the order of the layout: the ones on screen are served first.
            let mut picture = self.pictures.remove(at);
            // Back before it was forgotten here: its jobs were cancelled meanwhile.
            let came_back = !picture.was_seen && picture.settle_at == 0;
            picture.seen = true;
            if picture.view != view {
                picture.view = view;
                // Something to show meanwhile: wait for the size to rest.
                if table.phase(id) == Some(Phase::Shown) {
                    picture.settle_at = now.saturating_add(SETTLE_NS).max(1);
                } else {
                    picture.due = true;
                }
            } else if came_back {
                picture.due = true;
            }
            self.pictures.push(picture);
        }
        // Seen ones in the layout's order, the rest (still loading, or with jobs out) after.
        self.pictures.sort_by_key(|p| !p.seen);
        self.pump(table, acts);
    }

    /// The clock reached `now`: views that have rested are decoded for.
    pub(crate) fn tick(&mut self, now: u64, table: &Table, acts: &mut Vec<Act>) {
        for picture in &mut self.pictures {
            if picture.settle_at != 0 && picture.settle_at <= now {
                (picture.settle_at, picture.due) = (0, true);
            }
        }
        self.pump(table, acts);
    }

    /// The window seen of `id` moved (a pan): asked for at once.
    pub(crate) fn moved(&mut self, id: u32, table: &Table, acts: &mut Vec<Act>) {
        if let Some(picture) = self.pictures.iter_mut().find(|p| p.id == id) {
            picture.due |= picture.settle_at == 0;
        }
        self.pump(table, acts);
    }

    /// The file of `id` was read and handed to the broker (`ok`), or could not be.
    pub(crate) fn loaded(&mut self, id: u32, ok: bool, table: &Table, acts: &mut Vec<Act>) {
        match self.pictures.iter_mut().find(|p| p.id == id && p.source == Source::Loading) {
            Some(picture) => {
                picture.source = if ok { Source::Held } else { Source::Refused };
                picture.due = ok;
            }
            // Nobody waits for it any more.
            None if ok => acts.push(Act::DropSource { id }),
            None => {}
        }
        self.pump(table, acts);
    }

    /// The picture is no picture (its probe was refused, its decoder died): nothing more is
    /// asked for it.
    pub(crate) fn refused(&mut self, id: u32, acts: &mut Vec<Act>) {
        for out in self.out.iter_mut().filter(|o| o.id == id && !o.cancelled) {
            out.cancelled = true;
            acts.push(Act::Cancel { job: out.job });
        }
        if let Some(picture) = self.pictures.iter_mut().find(|p| p.id == id) {
            if picture.source == Source::Held {
                acts.push(Act::DropSource { id });
            }
            (picture.source, picture.due, picture.settle_at) = (Source::Refused, false, 0);
        }
    }

    /// The broker answered `job`: whose it was, what it computed and whether it had been
    /// cancelled here. The caller puts the result into the store, then calls [`Self::pump`].
    pub(crate) fn answered(&mut self, job: u32) -> Option<(u32, What, bool)> {
        let at = self.out.iter().position(|o| o.job == job)?;
        let out = self.out.remove(at);
        if let Some(picture) = self.pictures.iter_mut().find(|p| p.id == out.id) {
            picture.due |= picture.settle_at == 0 && picture.source == Source::Held;
        }
        Some((out.id, out.what, out.cancelled))
    }

    /// Asks for what is owed, within the bounds; gives back what nobody shows.
    pub(crate) fn pump(&mut self, table: &Table, acts: &mut Vec<Act>) {
        self.retire(acts);
        for at in 0..self.pictures.len() {
            let (id, view) = (self.pictures[at].id, self.pictures[at].view);
            if !self.pictures[at].seen || !self.pictures[at].due {
                continue;
            }
            let need = match table.facts(id) {
                Some(facts) => needs(
                    Some((facts.width, facts.height)),
                    view,
                    table.pan(id),
                    &|scaled, window| table.has(id, scaled, window),
                ),
                None => Need::Facts,
            };
            if need == Need::Decode(Vec::new()) {
                self.pictures[at].due = false;
                continue;
            }
            match self.pictures[at].source {
                Source::None => {
                    if self.room_for_a_source(acts) {
                        self.pictures[at].source = Source::Loading;
                        acts.push(Act::Load { id });
                    }
                }
                Source::Loading => {}
                Source::Refused => self.pictures[at].due = false,
                Source::Held => {
                    let class = |near: bool| match (view.fit, near) {
                        (Fit::Cover, _) => Class::Background,
                        (_, true) => Class::Near,
                        _ => Class::Visible,
                    };
                    let whole = |scaled: (u32, u32)| (0, 0, scaled.0, scaled.1);
                    let wanted: Vec<(What, Class)> = match need {
                        Need::Facts => alloc::vec![(What::Probe, class(false))],
                        Need::Decode(asks) => asks
                            .iter()
                            .map(|ask: &Ask| {
                                let window = ask.window.unwrap_or(whole(ask.scaled));
                                (What::Piece { scaled: ask.scaled, window }, class(ask.near))
                            })
                            .collect(),
                    };
                    let all = self.ask(id, &wanted, acts);
                    self.pictures[at].due = !all;
                }
            }
        }
    }

    /// Cancels the jobs of `id` nobody wants any more and submits the `wanted` ones not out
    /// yet. `true`: all of them are out.
    fn ask(&mut self, id: u32, wanted: &[(What, Class)], acts: &mut Vec<Act>) -> bool {
        for out in self.out.iter_mut().filter(|o| o.id == id && !o.cancelled) {
            if !wanted.iter().any(|(what, _)| *what == out.what) {
                out.cancelled = true;
                acts.push(Act::Cancel { job: out.job });
            }
        }
        let mut all = true;
        for &(what, class) in wanted {
            if self.out.iter().any(|o| o.id == id && o.what == what && !o.cancelled) {
                continue;
            }
            if self.out.len() >= MAX_OUT {
                all = false;
                break;
            }
            let job = self.next_job;
            self.next_job = self.next_job.wrapping_add(1).max(1);
            self.out.push(Out { job, id, what, cancelled: false });
            acts.push(Act::Submit { job, id, what, class });
        }
        all
    }

    /// Whether a file may be read now; makes room by giving back the source of a picture
    /// that is shown complete — the smallest first: a thumbnail is not zoomed into.
    fn room_for_a_source(&mut self, acts: &mut Vec<Act>) -> bool {
        let count = |pictures: &[Picture], source: Source| {
            pictures.iter().filter(|p| p.source == source).count()
        };
        if count(&self.pictures, Source::Loading) >= MAX_LOADS {
            return false;
        }
        if count(&self.pictures, Source::Loading) + count(&self.pictures, Source::Held)
            < MAX_SOURCES
        {
            return true;
        }
        let out = &self.out;
        let idle = self
            .pictures
            .iter_mut()
            .filter(|p| p.source == Source::Held && !p.due && p.settle_at == 0)
            .filter(|p| !out.iter().any(|o| o.id == p.id))
            .min_by_key(|p| weight(p.view));
        match idle {
            Some(picture) => {
                picture.source = Source::None;
                acts.push(Act::DropSource { id: picture.id });
                true
            }
            None => false,
        }
    }

    /// Pictures the layout no longer shows: their jobs are cancelled, and once none is out
    /// and no file is being read for them, their source is given back and they are forgotten
    /// here (the store keeps what was decoded while its budget allows).
    fn retire(&mut self, acts: &mut Vec<Act>) {
        for out in &mut self.out {
            let unseen = !self.pictures.iter().any(|p| p.id == out.id && p.seen);
            if unseen && !out.cancelled {
                out.cancelled = true;
                acts.push(Act::Cancel { job: out.job });
            }
        }
        let out = &self.out;
        self.pictures.retain(|p| {
            if p.seen || p.source == Source::Loading || out.iter().any(|o| o.id == p.id) {
                return true;
            }
            if p.source == Source::Held {
                acts.push(Act::DropSource { id: p.id });
            }
            false
        });
    }
}
