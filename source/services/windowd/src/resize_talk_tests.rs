// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host tests of the conversation about a window's size (`resize_talk.rs`): the rule alone, and
//! whole drags against both kinds of app — one that answers in place (`OP_SURFACE_RESIZE`), one
//! that makes its surface anew at every size — with the real surface table and size classes.

use super::*;
use crate::client_surface::{ClientSurfaces, SurfaceBuffer};
use nexus_display_proto::client_surface::FORMAT_BGRA8888;
use nexus_display_proto::surface_alloc::{size_class, stride_for};

const OWNER: u64 = 7;
/// The largest frame a drag can give in these tests.
const REACH: Size = (1920, 1024);

fn ask(w: u16, h: u16) -> Ask {
    Ask { w, h, inset: 0, flags: 0 }
}

fn window(frame: Size, surface: Option<(u16, u16)>) -> Window {
    Window {
        shown: true,
        dragged: false,
        frame,
        inset: 0,
        surface: surface.map(|(w, h)| (w, h, h)),
        buffer: surface,
    }
}

#[test]
fn one_size_is_under_way_and_the_latest_wins() {
    let mut t = ResizeTalk::default();
    assert_eq!(t.want(ask(650, 480), Some((640, 480))), Step::Send(ask(650, 480)));
    for w in 651..700 {
        assert_eq!(t.want(ask(w, 480), Some((640, 480))), Step::Nothing, "one is under way");
    }
    assert!(t.answered(Answer::InPlace));
    // Nothing in between is asked: the size is the frame's now.
    assert_eq!(t.want(ask(700, 480), Some((650, 480))), Step::Send(ask(700, 480)));
    assert!(t.answered(Answer::InPlace));
    assert_eq!(t.want(ask(700, 480), Some((700, 480))), Step::Nothing, "it fits");
}

#[test]
fn an_app_that_never_answers_gets_one_ask() {
    let mut t = ResizeTalk::default();
    let sent = (0..300u16)
        .filter(|i| t.want(ask(641 + i, 480), Some((640, 480))) != Step::Nothing)
        .count();
    assert_eq!(sent, 1);
}

#[test]
fn an_answer_of_another_size_ends_its_ask() {
    let mut t = ResizeTalk::default();
    assert_eq!(t.want(ask(500, 300), Some((640, 480))), Step::Send(ask(500, 300)));
    // The app keeps a size of its own.
    assert!(t.answered(Answer::Remade));
    assert_eq!(t.want(ask(500, 300), Some((640, 480))), Step::Nothing, "never the same again");
    assert_eq!(t.want(ask(510, 300), Some((640, 480))), Step::Send(ask(510, 300)), "a new one");
}

#[test]
fn another_inset_is_another_geometry() {
    let mut t = ResizeTalk::default();
    let barred = Ask { inset: 32, ..ask(640, 480) };
    assert_eq!(t.want(barred, Some((640, 480))), Step::Send(barred));
    assert!(t.answered(Answer::Remade));
    assert_eq!(t.want(barred, Some((640, 480))), Step::Nothing);
    assert_eq!(t.want(ask(640, 480), Some((640, 480))), Step::Send(ask(640, 480)));
}

#[test]
fn a_refused_send_is_asked_again() {
    let mut t = ResizeTalk::default();
    assert_eq!(t.want(ask(500, 300), Some((640, 480))), Step::Send(ask(500, 300)));
    assert!(!t.waits());
    t.unsent();
    assert!(t.waits(), "the app's next present is the occasion");
    assert_eq!(t.want(ask(500, 300), Some((640, 480))), Step::Send(ask(500, 300)));
    // The failed send may have closed the window: its slot's talk stays clean.
    t.reset();
    t.unsent();
    assert_eq!(t, ResizeTalk::default());
}

#[test]
fn a_closed_window_ends_the_drag() {
    let mut drag = Some(Drag { slot: 3, grab: () });
    assert!(!end_drag_of(&mut drag, 2), "another window closed");
    assert!(drag.is_some());
    assert!(end_drag_of(&mut drag, 3));
    assert!(drag.is_none(), "the slot's next window does not follow the pointer");
    assert!(!end_drag_of(&mut drag, 3));
    // And its conversation is over: the next window of the slot is asked for itself.
    let mut t = ResizeTalk::default();
    let _ = t.want(ask(500, 300), Some((640, 480)));
    t.reset();
    assert!(!t.open());
    assert_eq!(t.want(ask(500, 300), Some((640, 480))), Step::Send(ask(500, 300)));
}

#[test]
fn a_hidden_window_is_not_asked() {
    let mut t = ResizeTalk::default();
    let hidden = Window { shown: false, ..window((900, 600), Some((640, 480))) };
    assert_eq!(t.wants(&hidden), Step::Nothing);
    assert!(t.open(), "its frame is ahead of its app: a create does not set it back");
    let shown = Window { shown: true, ..hidden };
    assert_eq!(t.wants(&shown), Step::Send(ask(900, 600)), "asked when it is shown");
    // Hidden with nothing changed, nothing is owed.
    let mut t = ResizeTalk::default();
    let same = Window { shown: false, ..window((640, 480), Some((640, 480))) };
    assert_eq!(t.wants(&same), Step::Nothing);
    assert!(!t.open());
}

#[test]
fn a_window_without_a_picture_is_asked_after_its_first() {
    let mut t = ResizeTalk::default();
    assert_eq!(t.wants(&window((900, 600), None)), Step::Nothing);
    assert!(t.open(), "the create that arrives now takes the frame");
    assert!(t.answered(Answer::Remade), "the first picture is the occasion");
    assert_eq!(t.wants(&window((900, 600), Some((640, 480)))), Step::Send(ask(900, 600)));
    // A window nothing was asked of has no occasion.
    assert!(!ResizeTalk::default().answered(Answer::Remade));
}

#[test]
fn a_refused_create_is_asked_by_the_next_change_only() {
    let mut t = ResizeTalk::default();
    assert_eq!(t.wants(&window((900, 600), Some((640, 480)))), Step::Send(ask(900, 600)));
    t.create_refused();
    // No surface at all, and the next change still reaches the app.
    assert_eq!(t.wants(&window((910, 600), None)), Step::Send(ask(910, 600)));
    assert_eq!(t.wants(&window((920, 600), None)), Step::Nothing, "one under way");
}

/// How an app answers a rect.
#[derive(Clone, Copy, PartialEq, Eq)]
enum App {
    /// In place where its buffer holds the size, a new surface otherwise or when told to.
    InPlace,
    /// A new surface at every other size; a flag it does not know changes nothing.
    Anew,
}

/// A window, its app and gpud: the pieces of the runtime, with every buffer gpud made.
struct World {
    app: App,
    talk: ResizeTalk,
    surfaces: ClientSurfaces,
    id: Option<u32>,
    frame: Size,
    dragged: bool,
    /// The one rect in the app's queue, and how many it was sent.
    queue: Vec<Ask>,
    asked: usize,
    /// The sizes gpud was asked for and could give.
    made: Vec<(u16, u16)>,
    /// gpud has no memory for more rows than this.
    most_rows: u16,
    seq: u32,
}

impl World {
    /// A window of `frame` with its first picture.
    fn new(app: App, frame: Size) -> Self {
        let mut w = Self {
            app,
            talk: ResizeTalk::default(),
            surfaces: ClientSurfaces::new(),
            id: None,
            frame,
            dragged: false,
            queue: Vec::new(),
            asked: 0,
            made: Vec::new(),
            most_rows: u16::MAX,
            seq: 0,
        };
        w.create((frame.0 as u16, frame.1 as u16));
        w.made.clear();
        w
    }

    fn surface(&self) -> crate::client_surface::ClientSurface {
        *self.id.and_then(|id| self.surfaces.get_by_id(id)).expect("a surface")
    }

    fn buffer(&self) -> (u16, u16) {
        self.surface().buffer.map(|b| (b.width, b.rows)).expect("a buffer")
    }

    fn size(&self) -> Size {
        let s = self.surface();
        (u32::from(s.width), u32::from(s.height))
    }

    /// `want_content_rect`.
    fn want(&mut self) {
        let s = self.surface();
        let window = Window {
            shown: true,
            dragged: self.dragged,
            frame: self.frame,
            inset: 0,
            surface: Some((s.width, s.height, s.rows)),
            buffer: Some(self.buffer()),
        };
        if let Step::Send(a) = self.talk.wants(&window) {
            self.queue.push(a);
            self.asked += 1;
        }
    }

    fn answered(&mut self, how: Answer) {
        if self.talk.answered(how) {
            self.want();
        }
    }

    fn begin(&mut self) {
        self.dragged = true;
        self.talk.drag_begins();
    }

    fn drag_to(&mut self, frame: Size) {
        self.frame = frame;
        self.talk.drag_step();
        self.want();
    }

    fn release(&mut self) -> DragCounts {
        self.dragged = false;
        let counts = self.talk.drag_ends();
        self.want();
        counts
    }

    /// A create of `size` with a store as large as the page, its buffer, its first present.
    fn create(&mut self, (w, h): (u16, u16)) {
        let rows = (2 * h).min(3072);
        if let Some(old) = self.id.take() {
            self.surfaces.destroy(old).expect("destroys");
        }
        let id = self.surfaces.create(w, h, (rows, w), FORMAT_BGRA8888).expect("creates");
        let mut size = self.talk.buffer_size((w, h, rows), self.dragged.then_some(REACH));
        if size.1 > self.most_rows {
            size = self.talk.buffer_refused().expect("asked once more without the room");
        }
        let (width, rows) = size_class(size.0, size.1);
        self.made.push((width, rows));
        let buffer = SurfaceBuffer {
            source: id,
            stride: stride_for(width),
            width,
            rows,
            slots: 2,
            cache_block: 0,
        };
        self.surfaces.bind_buffer(id, buffer, None).expect("binds");
        self.id = Some(id);
        self.surfaces.present(id, (1, 0), &[], 0).expect("presents");
        self.seq = 1;
        self.answered(Answer::Remade);
    }

    /// The app takes the rect that waits for it.
    fn app_runs(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let a = self.queue.remove(0);
        let (now, held) = (self.size(), self.buffer());
        let rows = (2 * a.h).min(3072);
        let fits = a.w <= held.0 && rows <= held.1;
        match self.app {
            App::InPlace if fits && a.flags & RECT_REMAKE == 0 => {
                let id = self.id.expect("a surface");
                let g = (a.w, a.h, rows, a.w);
                self.surfaces.resize(id, Some(OWNER), OWNER, g).expect("stages");
                self.seq += 1;
                let slot = (self.seq % 2) as u8;
                self.surfaces.present(id, (self.seq, slot), &[], 0).expect("presents");
                self.answered(Answer::InPlace);
            }
            App::Anew if now == (u32::from(a.w), u32::from(a.h)) => {}
            _ => self.create((a.w, a.h)),
        }
    }
}

/// A 30-step drag from 640×480 to 1240×780.
fn step(i: u32) -> Size {
    (640 + i * 20, 480 + i * 10)
}

#[test]
fn no_new_buffer_within_the_reserve() {
    let mut w = World::new(App::InPlace, (640, 480));
    w.begin();
    for i in 1..=30 {
        w.drag_to(step(i));
        assert!(w.queue.len() <= 1, "one under way");
        w.app_runs();
        assert_eq!(w.size(), step(i), "the app is at the frame's size");
        assert_eq!(w.made.len(), 1, "one buffer with room, none after it");
    }
    let counts = w.release();
    assert_eq!((counts.steps, counts.in_place, counts.remade), (30, 29, 1));
    assert_eq!(counts.answers(), 30);
    w.app_runs();
    assert_eq!(w.made.len(), 2, "one more at the release");
    assert_eq!(w.buffer(), size_class(1240, 1560), "of the window's own size");
}

#[test]
fn a_late_app_skips_the_sizes_between() {
    let mut w = World::new(App::InPlace, (640, 480));
    w.begin();
    for i in 1..=30 {
        w.drag_to(step(i));
        if i % 4 == 0 {
            w.app_runs();
        }
    }
    assert!(w.asked <= 9, "an ask per answer, not per step: {}", w.asked);
    w.release();
    for _ in 0..4 {
        w.app_runs();
    }
    assert_eq!(w.size(), (1240, 780), "the last size arrives");
    assert!(w.queue.is_empty());
}

#[test]
fn the_reserve_is_given_back_at_release_and_ends() {
    let mut w = World::new(App::InPlace, (640, 480));
    w.begin();
    w.drag_to((700, 500));
    w.app_runs();
    let room = w.buffer();
    assert!(window_size::oversized(room, (700, 1000)));
    w.drag_to((720, 500));
    w.app_runs();
    w.release();
    assert_eq!(w.queue, [Ask { flags: RECT_REMAKE, ..ask(720, 500) }], "asked at once: it fits");
    w.app_runs();
    assert_eq!(w.buffer(), size_class(720, 1000));
    // It ends there: nothing is owed, whatever wants now.
    let asked = w.asked;
    for _ in 0..5 {
        w.want();
        w.app_runs();
    }
    assert_eq!((w.asked, w.made.len()), (asked, 2));
    // A drag that needed no room gives none back.
    let mut w = World::new(App::InPlace, (640, 480));
    w.begin();
    w.release();
    assert_eq!((w.asked, w.made.len()), (0, 0));
}

#[test]
fn a_refused_reserve_is_asked_again_at_the_fit_size() {
    let mut w = World::new(App::InPlace, (640, 480));
    w.most_rows = 1500;
    w.begin();
    w.drag_to((700, 500));
    w.app_runs();
    assert_eq!(w.made, [size_class(700, 1000)], "the surface's own size");
    assert_eq!(w.size(), (700, 500), "the window is served, only without room");
    // Asked once more, never twice; and a create without room has nothing to ask again.
    assert_eq!(w.talk.buffer_refused(), None);
    assert_eq!(w.talk.buffer_size((640, 480, 960), None), (640, 960));
    assert_eq!(w.talk.buffer_refused(), None);
}

/// The other kind of app: a new surface at every size, as every app answers before it knows
/// `OP_SURFACE_RESIZE`. A remake at the size it has says nothing to it — and holds nothing up.
#[test]
fn an_app_that_makes_its_surface_anew_follows_too() {
    let mut w = World::new(App::Anew, (640, 480));
    w.begin();
    for i in 1..=30 {
        w.drag_to(step(i));
        assert!(w.queue.len() <= 1);
        w.app_runs();
        assert_eq!(w.size(), step(i));
    }
    let counts = w.release();
    assert_eq!((counts.in_place, counts.remade), (0, 30));
    assert_eq!(w.queue.len(), 1, "the room is asked back");
    w.app_runs();
    assert_eq!(w.made.len(), 30, "it did not answer");
    w.frame = (960, 1000);
    w.want();
    w.app_runs();
    assert_eq!(w.size(), (960, 1000), "a tile after it still arrives");
    assert_eq!(w.buffer(), size_class(960, 2000), "and took the room with it");
    w.want();
    assert!(w.queue.is_empty(), "nothing is owed any more");
}
