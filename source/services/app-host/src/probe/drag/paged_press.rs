// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A press whose Tap waits (`hold_tap`): one inside an uncovered paged viewport (TASK-0354 P12,
//! the launcher's pages) and one whose chain holds a `LongPress` (RFC-0133). Either ends as
//! exactly one of a `Tap` at the release, a `LongPress`, a drag, or nothing —
//! `pager_math::Press` decides, the host-tested part. The feedback shows at the press as
//! anywhere else. In a paged viewport the axis locks past 6 px (`pager_math::axis_lock`): along
//! the track the feedback lets go and the track follows (`pager_drag`), across it the press is
//! an ordinary drag; a release of the track turns or returns it (`pager_release`); a leave
//! returns it. With a `LongPress` in the chain a one-shot deadline — the press plus 480 ms,
//! one of the host's timer deadlines (`probe/overlay.rs`) — fires it while the button is down
//! and the pointer within the slop; the press is over then, its release dispatches nothing. One
//! bounded trace line per long press (`apphost: long press …`), coordinates and the box only.

use core::sync::atomic::{AtomicU32, Ordering};

use super::Drag;
use crate::pager_math::{axis_lock, with_press_ctrl, GestureEnd, Lock, Press, LONG_PRESS_NS};
use crate::probe::interaction::TapOutcome;
use nexus_dsl_runtime::Damage;

impl crate::probe::DslApp {
    /// A tap on `target` (the handler and its animated part) is held for the release when it
    /// landed in a paged viewport, or when its point resolved a `LongPress` handler (`long`) —
    /// that press also arms its deadline. `false`: the tap dispatches now, as always.
    pub(in crate::probe) fn hold_tap(
        &mut self,
        target: (Option<usize>, Option<usize>),
        long: bool,
    ) -> bool {
        let Some(drag) = self.drag else { return false };
        // A press with no time (the clock failed) arms no deadline: it would be due at once.
        let long = long && drag.t0 != 0;
        let press = Press::at_press(drag.paged.is_some(), target.0.is_some(), long, drag.track);
        self.drag = Some(Drag { held: Some(target), ..drag }.decided(press));
        press.held_tap
    }

    /// Whether the press point `(x, y)` resolves a `LongPress` handler in its chain (the way the
    /// drag rule resolves `DragStart`); the box that takes it.
    pub(in crate::probe) fn long_press_at(&self, x: i32, y: i32) -> Option<usize> {
        let (views, nv) = self.hit_views();
        self.view.hover_box_id_scrolled(
            &self.layout.boxes,
            "LongPress",
            nexus_layout_types::FxPx::new(x),
            nexus_layout_types::FxPx::new(y),
            &views[..nv],
        )
    }

    /// The armed long press's deadline (absolute monotonic ns), one of the host's one-shot
    /// deadlines; `None` once the release, a leave or the slop crossing disarmed it.
    pub(in crate::probe) fn long_press_deadline(&self) -> Option<u64> {
        self.drag.filter(|d| d.long).map(|d| d.t0.saturating_add(LONG_PRESS_NS).max(1))
    }

    /// Whether the held press is a `LongPress` at `now_ns` (`Press::long_press_due`).
    pub(in crate::probe) fn long_press_due(&self, now_ns: u64) -> bool {
        self.drag.is_some_and(|d| d.press().long_press_due(now_ns.saturating_sub(d.t0)))
    }

    /// The deadline fired with the button down and the pointer within the slop: the press ends
    /// as a `LongPress` on the box its press point resolves now (a re-emit since the press may
    /// have renumbered the boxes) — with the press's facts. The press is dropped first: its
    /// release finds none and dispatches nothing, no drag grows from it. Whether the model
    /// changed.
    pub(in crate::probe) fn long_press_fire(&mut self) -> bool {
        let Some(drag) = self.drag.take_if(|d| d.long) else { return false };
        let (sx, sy) = drag.start;
        let Some(box_id) = self.long_press_at(sx, sy) else { return false };
        let damage = with_press_ctrl(drag.ctrl, || self.dispatch(box_id, "LongPress"));
        static LONG_PRESSES: AtomicU32 = AtomicU32::new(0);
        if !self.taps_are_keystrokes && LONG_PRESSES.fetch_add(1, Ordering::Relaxed) < 8 {
            crate::probe::raw_marker(&alloc::format!(
                "apphost: long press ({sx},{sy}) hit={box_id} damage={damage:?}"
            ));
        }
        self.settle(damage)
    }

    /// A move of a press in a paged viewport: `Some(damage)` when the track decided it (still
    /// undecided, or locked along the track), `None` when it is an ordinary drag (across the
    /// track, or no paged viewport) — the caller's path runs.
    pub(super) fn track_move(&mut self, drag: Drag, x: i32, y: i32) -> Option<Option<Damage>> {
        let k = drag.paged?;
        let (dx, dy) = (x - drag.start.0, y - drag.start.1);
        let lock = match drag.lock {
            Lock::Undecided => axis_lock(dx, dy),
            locked => locked,
        };
        match lock {
            Lock::Undecided => Some(None),
            Lock::Cross => {
                self.drag = Some(Drag { lock, ..drag });
                None
            }
            Lock::Track => {
                if drag.lock != Lock::Track {
                    // The press is no tap any more: its feedback lets go.
                    self.drag = Some(Drag { lock, ..drag });
                    self.interaction_release();
                }
                self.pager_drag(k, dx);
                Some(None)
            }
        }
    }

    /// The release of a press at `(x, y)`: the track of a paged viewport turns or returns, or
    /// the held Tap dispatches at the press point with the press's facts, or nothing — never
    /// two. Whether the model changed.
    pub(super) fn track_end(&mut self, drag: Drag, (x, _): (i32, i32)) -> bool {
        let (sx, sy) = drag.start;
        match drag.press().released() {
            GestureEnd::Track => {
                let Some(k) = drag.paged else { return false };
                let dt = super::super::nsec_now().saturating_sub(drag.t0);
                self.dispatched(|d| d.pager_release(k, x - sx, dt))
            }
            GestureEnd::Tap => {
                let Some((hit, part)) = drag.held else { return false };
                let outcome = with_press_ctrl(drag.ctrl, || self.tap_dispatch(sx, sy, hit, part));
                // A part press the dispatch started (the toggle's thumb) lets go with the button.
                let released = self.interaction_release();
                outcome == TapOutcome::Repainted || released
            }
            GestureEnd::Nothing => false,
        }
    }

    /// The pointer left the surface: a held Tap is dropped and its deadline disarmed, a dragged
    /// track returns to its page.
    pub(super) fn track_leave(&mut self) -> bool {
        let Some(drag) = self.drag else { return false };
        match (drag.lock, drag.paged) {
            (Lock::Track, Some(k)) => {
                self.drag = None;
                self.dispatched(|d| d.pager_release(k, 0, u64::MAX))
            }
            _ => {
                self.drag = Some(drag.decided(drag.press().left()));
                false
            }
        }
    }
}
