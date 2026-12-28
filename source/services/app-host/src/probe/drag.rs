// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the pointer frames that are not taps (RFC-0095) — hover motion and its leave, and
//! the drag gesture: windowd sends `INPUT_KIND_DRAG` while the primary button holds a press on
//! this surface and `INPUT_KIND_RELEASE` when it lets go. A press arms a drag; once the pointer
//! moved past `SLOP` the page's `on DragStart` is hit-tested at the PRESS point, and the box
//! that took it hears every `DragMove` and the `DragEnd` (the release) wherever the pointer
//! goes (`View::fire_on_box`). `device.dragX`/`dragY`/`dragStartX`/`dragStartY` carry the
//! pointer and the press, surface pixels; one app-host per process, so a process-wide cell is
//! their honest home — every `device_for` reads it.
//!
//! Lazy and reactive: a DRAG frame only NOTES the newest position; the present loop computes it
//! once, right before the frame that shows it (`drag_flush`) — positions that arrive while a
//! present is in flight are superseded, never computed. The frame that starts a drag is also its
//! first move, the release its last move and its end — each pair dispatched together and laid
//! out once. The damage is the layout diff of the change (`layout_diff`: a dragged selection
//! repaints the hole's rows, not the frame), and glass regions are re-declared only when a glass
//! root moved. The release carries the gesture's last position (windowd parks on it), so a drag
//! whose motion frames were lost still starts, moves and ends where the pointer let go. One
//! bounded trace line per gesture (`apphost: drag …`, the tap trace's sibling) — never in the
//! keyboard overlay, where a press is a keystroke. A press whose chain holds a `LongPress`
//! (RFC-0133) holds its Tap and arms a deadline instead — `drag/paged_press.rs`; the slop
//! crossing that starts a drag disarms it (`press_moved`). It counts the gesture's pointer history
//! (RFC-0113 §2: a DRAG carries every sample since the last one): frames, samples, the most in
//! one frame, the folded ones — at a 1000 Hz device several per frame.
//!
//! A hover is motion, never a raster (RFC-0116): its layer fades on the compositor. The line
//! `apphost: hops hover (n= rastered=)` counts, per `INPUT_WINDOW` hovers that changed the
//! hovered control, how many asked for a raster — 0 is TASK-0353 P7's gate.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the dispatch rule in `nexus-dsl-runtime/tests/drag_gesture.rs`, the damage in
//!   `layout_diff`'s tests; the wire path by the usb-visible lane's selection drag
//!   (`screencapd: saved (kind=area …)`)

use core::sync::atomic::{AtomicI32, Ordering};

use crate::pager_math::Press;
use nexus_display_proto::client_surface as wire;
use nexus_display_proto::surface_input::{decode_surface_motion, PointerFacts};
use nexus_display_proto::surface_motion::MotionBatch;
use nexus_dsl_runtime::Damage;
use nexus_ipc::{Client as _, KernelClient, Wait};

mod paged_press;

/// Pointer travel (pixels, either axis) before a held press becomes a drag.
const SLOP: i32 = crate::pager_math::PRESS_SLOP_PX;

/// A press a drag may grow from.
#[derive(Clone, Copy, Debug)]
pub(super) struct Drag {
    start: (i32, i32),
    /// The box that took `DragStart`; `Some(None)` once the press was found to start none.
    taken: Option<Option<usize>>,
    /// The newest DRAG position not computed yet — every later one supersedes it.
    pending: Option<(i32, i32)>,
    /// The gesture's pointer history: (frames, samples, the most in one frame, folded).
    history: (u32, u32, usize, u32),
    /// The uncovered paged layer the press landed in (`drag/paged_press.rs`), its axis lock, the
    /// Tap held for the release (handler, animated part), and when the press landed (ns).
    paged: Option<usize>,
    /// The press landed on a slider's track (a bind that reads the pointer's place on it): the
    /// drag writes its value, and the slider's press holds through it.
    track: bool,
    lock: crate::pager_math::Lock,
    held: Option<(Option<usize>, Option<usize>)>,
    t0: u64,
    /// The press point resolved a `LongPress` handler and the deadline `t0 + LONG_PRESS_NS` is
    /// armed (RFC-0133, `drag/paged_press.rs`); cleared by the slop crossing and a leave.
    long: bool,
    /// The press held Ctrl: `device.pressCtrl` while its Tap or LongPress is dispatched.
    ctrl: bool,
}

impl Drag {
    /// The press's decisions (`pager_math::Press`, the host-tested part).
    fn press(&self) -> Press {
        Press { lock: self.lock, held_tap: self.held.is_some(), long_armed: self.long }
    }

    /// Whether the press held Ctrl (`device.pressCtrl` for its Tap at the press).
    pub(super) fn held_ctrl(&self) -> bool {
        self.ctrl
    }

    /// This press after `press` decided: a dropped Tap and a disarmed deadline stay so.
    fn decided(self, press: Press) -> Self {
        Self { held: self.held.filter(|_| press.held_tap), long: press.long_armed, ..self }
    }
}

/// A pointer frame that is not a tap's facts alone: `(surface, kind, x, y, facts, motion)` — a
/// MOVE or DRAG brings its samples (RFC-0113 §2), any other pointer frame none.
pub(super) fn decode_pointer(
    frame: &[u8],
) -> Option<(u32, u8, u16, u16, PointerFacts, Option<MotionBatch>)> {
    if let Some((surface, kind, x, y, motion)) = decode_surface_motion(frame) {
        return Some((surface, kind, x, y, PointerFacts::default(), Some(motion)));
    }
    let (surface, kind, x, y, facts) = wire::decode_surface_input(frame)?;
    Some((surface, kind, x, y, facts, None))
}

static DRAG_X: AtomicI32 = AtomicI32::new(0);
static DRAG_Y: AtomicI32 = AtomicI32::new(0);
static START_X: AtomicI32 = AtomicI32::new(0);
static START_Y: AtomicI32 = AtomicI32::new(0);

fn set_cell(x: i32, y: i32, start: (i32, i32)) {
    DRAG_X.store(x, Ordering::Relaxed);
    DRAG_Y.store(y, Ordering::Relaxed);
    START_X.store(start.0, Ordering::Relaxed);
    START_Y.store(start.1, Ordering::Relaxed);
}

/// The drag axes the device env carries: `(x, y, start x, start y)`; zero outside a drag.
pub(crate) fn current() -> (i32, i32, i32, i32) {
    (
        DRAG_X.load(Ordering::Relaxed),
        DRAG_Y.load(Ordering::Relaxed),
        START_X.load(Ordering::Relaxed),
        START_Y.load(Ordering::Relaxed),
    )
}

impl super::DslApp {
    /// A primary press landed on this surface (the tap): a drag may grow from it. `ctrl`: the
    /// press held Ctrl (`device.pressCtrl` while its Tap or LongPress is dispatched).
    pub(super) fn arm_drag(&mut self, x: i32, y: i32, ctrl: bool) {
        let (views, nv) = self.hit_views();
        let px = nexus_layout_types::FxPx::new;
        let track = self.view.track_at(&self.layout.boxes, px(x), px(y), &views[..nv]);
        self.drag = Some(Drag {
            start: (x, y),
            taken: None,
            pending: None,
            history: (0, 0, 0, 0),
            paged: self.paged_layer_at(x, y),
            track,
            lock: crate::pager_math::Lock::Undecided,
            held: None,
            t0: super::nsec_now(),
            long: false,
            ctrl,
        });
    }

    /// The pointer of the held press is at `(x, y)`: past the slop its deadline is disarmed and,
    /// outside a paged viewport, its held Tap dropped (`Press::moved`) — at once, before the
    /// deadline could run on a position the present loop has not computed yet.
    fn press_moved(&mut self, x: i32, y: i32) {
        if let Some(drag) = self.drag {
            let (dx, dy) = (x - drag.start.0, y - drag.start.1);
            self.drag = Some(drag.decided(drag.press().moved(drag.paged.is_some(), dx, dy)));
        }
    }

    /// A DRAG's pointer samples, counted for the gesture's trace line.
    pub(super) fn note_motion(&mut self, kind: u8, motion: &MotionBatch) {
        if let Some(drag) = self.drag.as_mut().filter(|_| kind == wire::INPUT_KIND_DRAG) {
            let (frames, samples, max, folded) = &mut drag.history;
            let n = motion.samples().len();
            *frames = frames.saturating_add(1);
            *samples = samples.saturating_add(n as u32);
            *max = (*max).max(n);
            *folded = folded.saturating_add(u32::from(motion.folded()));
        }
    }

    /// One pointer frame that is not a tap: hover motion, leave, drag motion, release.
    pub(super) fn pointer_frame(
        &mut self,
        client: &KernelClient,
        surface_id: u32,
        kind: u8,
        x: i32,
        y: i32,
    ) {
        // A press in a paged viewport may leave its track gliding (release, leave), and so may a
        // held Tap dispatched at the release (a pager verb): the pulse.
        let paged = self.drag.is_some_and(|d| d.paged.is_some() || d.held.is_some());
        let mut glide = false;
        let repaint = match kind {
            wire::INPUT_KIND_DRAG => {
                // Noted, not computed: the present loop computes the newest (`drag_flush`).
                if let Some(drag) = self.drag.as_mut() {
                    drag.pending = Some((x, y));
                }
                self.press_moved(x, y);
                self.pointer = Some((x, y));
                // The pointer left the pressed control: its press lets go (RFC-0116) — a
                // slider's holds through its drag, wherever the pointer goes.
                let slides = self.drag.is_some_and(|d| d.track);
                !slides && self.press_left(x, y) && self.interaction_release()
            }
            wire::INPUT_KIND_RELEASE => {
                // The press lets go first: its spring back survives the drag's re-emit.
                let released = self.interaction_release();
                let ended = self.drag_end(x, y) || released;
                self.grab = false;
                // A released track glides on the frame pulse, whatever the release repainted.
                glide = paged && self.momentum_active();
                ended
            }
            wire::INPUT_KIND_LEAVE => {
                (self.hover_text, self.grab) = (false, false);
                // The layers fade out (motion), a held press lets go, a held Tap is dropped and a
                // dragged track returns.
                let released = self.interaction_release();
                let returned = self.track_leave();
                glide = paged && self.momentum_active();
                self.hover_clear() || released || returned
            }
            _ => {
                // Over a text field the pointer is the I-beam (the hint below).
                self.text_hover(x, y);
                // Frame-aligned hover: the layer fades (motion, RFC-0109) — never a raster.
                let damage_before = self.pending;
                let changed = self.hover(x, y);
                if changed {
                    self.note_hover(self.pending != damage_before);
                }
                changed
            }
        };
        self.cursor_hint_sync(client, surface_id);
        // Started springs, animations and layer fades tick on the frame pulse.
        if (repaint && (self.anim_active() || self.layers_live())) || glide {
            let _ = client.send(&wire::encode_surface_frame_req(surface_id), Wait::Blocking);
        }
    }

    /// A hover that changed the hovered control: counted, and whether it asked for a raster; the
    /// window's line every `INPUT_WINDOW` such hovers.
    fn note_hover(&mut self, rastered: bool) {
        self.hover_window.0 += 1;
        self.hover_window.1 += u32::from(rastered);
        if self.hover_window.0 >= nexus_ux_budgets::INPUT_WINDOW {
            let (n, rastered) = core::mem::take(&mut self.hover_window);
            super::raw_marker(&alloc::format!("apphost: hops hover (n={n} rastered={rastered})"));
        }
    }

    /// Computes the newest noted drag position — once, right before the frame that shows it (the
    /// present loop calls this when no present is in flight; nothing noted = nothing to do).
    pub(super) fn drag_flush(&mut self, client: &KernelClient, surface_id: u32) {
        let Some((x, y)) = self.drag.as_mut().and_then(|d| d.pending.take()) else { return };
        // A press on the focused text field: the drag selects (TASK-0346 P2), no gesture — the
        // selection is the field's rows.
        if let Some(repaint) = self.drag_text(x, y) {
            if repaint {
                self.damage_field();
            }
            return;
        }
        let damage = self.drag_move(x, y);
        self.cursor_hint_sync(client, surface_id);
        if self.settle(damage) && self.anim_active() {
            let _ = client.send(&wire::encode_surface_frame_req(surface_id), Wait::Blocking);
        }
    }

    /// The pointer with the press held at `(x, y)`: starts the drag past the slop (the start is
    /// also the first move — the pointer is already past the press), then moves it. Dispatches
    /// only; the caller lays out once (`settle`).
    fn drag_move(&mut self, x: i32, y: i32) -> Option<Damage> {
        // A press in a paged viewport: the track decides first (`drag/paged_press.rs`).
        if let Some(done) = self.track_move(self.drag?, x, y) {
            return done;
        }
        let drag = self.drag?;
        let box_id = match drag.taken {
            Some(Some(box_id)) => box_id,
            Some(None) if drag.track => return self.track_to(drag.start, x),
            Some(None) => {
                self.grab = self.picture_pan(drag.t0, drag.start, (x, y));
                return None;
            }
            // A press on a slider's track: its thumb follows the pointer from the first move —
            // the press already put it under the pointer, so there is no slop to cross.
            None if drag.track => {
                self.drag = Some(Drag { taken: Some(None), ..drag });
                self.grab = true;
                return self.track_to(drag.start, x);
            }
            None => {
                let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                if dx.abs().max(dy.abs()) < SLOP {
                    return None;
                }
                let (sx, sy) = drag.start;
                let (views, nv) = self.hit_views();
                let hit = self.view.hover_box_id_scrolled(
                    &self.layout.boxes,
                    "DragStart",
                    nexus_layout_types::FxPx::new(sx),
                    nexus_layout_types::FxPx::new(sy),
                    &views[..nv],
                );
                self.drag = Some(Drag { taken: Some(hit), ..drag });
                // No node takes the drag: a picture larger than its box moves inside it.
                let Some(box_id) = hit else {
                    self.grab = self.picture_pan(drag.t0, drag.start, (x, y));
                    return None;
                };
                set_cell(x, y, drag.start);
                let started = self.dispatch(box_id, "DragStart");
                return started.max(self.dispatch(box_id, "DragMove"));
            }
        };
        set_cell(x, y, drag.start);
        self.dispatch(box_id, "DragMove")
    }

    /// The button went up: the drag moves to the release point (it supersedes a noted position;
    /// motion frames may have been lost) and ends there — one layout for both.
    fn drag_end(&mut self, x: i32, y: i32) -> bool {
        if let Some(drag) = self.drag.as_mut() {
            drag.pending = None;
        }
        // Motion frames may have been lost: a release past the slop is no Tap either.
        self.press_moved(x, y);
        // A selection drag ends where the pointer let go (TASK-0346 P2).
        if let Some(repaint) = self.drag_text(x, y) {
            self.release_text();
            self.drag = None;
            if repaint {
                self.damage_field();
            }
            return repaint;
        }
        let mut damage = self.drag_move(x, y);
        let Some(drag) = self.drag.take() else { return self.settle(damage) };
        if let Some(Some(box_id)) = drag.taken {
            set_cell(x, y, drag.start);
            damage = damage.max(self.dispatch(box_id, "DragEnd"));
        }
        let repaint = self.settle(damage);
        let paged = self.track_end(drag, (x, y));
        let repaint = repaint || paged;
        self.trace_drag(drag, (x, y));
        set_cell(0, 0, (0, 0));
        repaint
    }

    /// ONE line per drag gesture — where it started, where it let go, the box that took
    /// `DragStart` (`None`: no box starts a drag there). Bounded like the tap trace; a plain
    /// tap (no drag) and the keyboard overlay say nothing.
    fn trace_drag(&self, drag: Drag, end: (i32, i32)) {
        static DRAGS: crate::line_rate::LineRate = crate::line_rate::LineRate::new();
        let Some(hit) = drag.taken else { return };
        if self.taps_are_keystrokes || !DRAGS.admit(super::nsec_now(), 8) {
            return;
        }
        let (sx, sy) = drag.start;
        let (ex, ey) = end;
        let (frames, samples, max, folded) = drag.history;
        super::raw_marker(&alloc::format!(
            "apphost: drag ({sx},{sy})->({ex},{ey}) hit={hit:?} history(frames={frames} \
             samples={samples} max={max} folded={folded})"
        ));
    }

    /// The press held on a slider's track since `start`, the pointer now at `x`: the bound value
    /// follows it (`View::drag_track`, the rule a tap applies). The layout waits for `settle`.
    fn track_to(&mut self, start: (i32, i32), x: i32) -> Option<Damage> {
        let tokens = super::tokens_for(self.theme_mode);
        let device = super::device_for(
            self.shell_profile,
            self.w,
            &self.locale_tag,
            &self.keymap,
            self.theme_mode,
        );
        let locale = super::app_locale!(self);
        let (views, nv) = self.hit_views();
        let px = nexus_layout_types::FxPx::new;
        self.view
            .drag_track(
                tokens,
                &device,
                &locale,
                &self.layout.boxes,
                (px(start.0), px(start.1)),
                px(x),
                &views[..nv],
            )
            .ok()
            .flatten()
    }

    /// Dispatches `trigger` on `box_id`: the store moves and the scene re-emits; the layout waits
    /// for `settle`.
    pub(super) fn dispatch(&mut self, box_id: usize, trigger: &str) -> Option<Damage> {
        let tokens = super::tokens_for(self.theme_mode);
        let device = super::device_for(
            self.shell_profile,
            self.w,
            &self.locale_tag,
            &self.keymap,
            self.theme_mode,
        );
        let locale = super::app_locale!(self);
        self.view
            .fire_on_box(tokens, &device, &locale, &mut self.host, box_id, trigger)
            .ok()
            .flatten()
    }

    /// Lays out what the dispatches changed and names the damage: a layout change repaints the
    /// rectangles the layout diff names (glass regions re-declared only when a glass root
    /// moved), a paint change the frame. `true` when the model changed.
    pub(super) fn settle(&mut self, damage: Option<Damage>) -> bool {
        match damage {
            Some(Damage::Layout) => {
                if let Some((_, old_boxes)) = self.relayout_diffed() {
                    self.tree_dirty |=
                        crate::layout_diff::glass_roots_changed(&old_boxes, &self.layout.boxes);
                }
            }
            Some(Damage::Paint) => self.pending.whole(),
            _ => return false,
        }
        // The dispatch re-emitted the scene: a changed `.animate` value starts its motion.
        self.anim_sync();
        true
    }
}
