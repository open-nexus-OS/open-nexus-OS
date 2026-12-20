// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The compositor's frame pulse in the app (RFC-0110): the scroll layers' physics, the
//! DSL animations and the interaction layers' fades advance to the time the next frame is shown,
//! the damage they owe is merged, the next pulse is asked for while motion is live — and the
//! motion chain's hop is kept (RFC-0108 §hops, TASK-0354 P1: `nexus_ux_budgets::chains::
//! MotionHops`; its line when an episode falls silent). Split out of the event loop
//! (`probe/mod.rs`, structure ratchet). A wake that is no event — a service's reply, the timer —
//! asks a pulse for what only the loop's tail shows (`tail_owed`).
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the hop on the host (`nexus-ux-budgets`); the scroll and animation ticks by
//!   the QEMU lanes (`windowd: frames(moved=)`, the DSL conformance tests); the line on the board

use super::*;

impl DslApp {
    /// One frame pulse: `at` is the shown time it names (the own clock under a plain pulse).
    pub(super) fn on_frame_pulse(
        &mut self,
        at: Option<u64>,
        client: &KernelClient,
        surface_id: u32,
    ) {
        // A pulse that finds motion live is a wake-up and starts the motion hop; the present
        // that answers it ends the hop (`band.rs`).
        let live = self.momentum_active() || self.anim_active() || self.layers_live();
        self.motion_hops.pulse(nsec_now(), live);
        // The hover and press layers fade by opacity: motion frames, never a raster.
        if self.layers_tick(at.unwrap_or_else(nsec_now)) {
            self.motion_dirty = true;
        }
        // The scroll layers' physics: offsets committed as motion, never a raster; an
        // `EndReached` that loaded more is a model change (its relayout names it). A covered
        // layer still gliding paints in the base: its viewport, at its new offset.
        let shown = self.base_shows();
        self.dispatched(|d| d.momentum_tick(at));
        self.damage_views(&shown, None);
        // Animation tick: damage EXACTLY the animated nodes' rectangles (old and new
        // transformed AABB) — the 120Hz damage contract; a full repaint per breathe tick
        // starved the input path.
        self.anim_tick(at);
        let still = self.momentum_active() || self.anim_active() || self.layers_live();
        if still || self.bands_pending() {
            let req = wire::encode_surface_frame_req(surface_id);
            let _ = client.send(&req, Wait::Blocking);
        }
        // The episode fell silent: its line — now, or with the answer to this pulse's frame.
        if let Some(line) = self.motion_hops.settled(still) {
            say_motion(line);
        }
    }

    /// What a wake that is no event CHANGED that only the loop's tail shows — a motion layer's
    /// changed rows, a band to fill, the motion — with no present in flight (its ack runs the tail
    /// anyway) and nothing for the wake's own present (the base's damage, the tree). The pulse
    /// asked for then wakes the tail. Without it a service's reply into a motion layer waited for
    /// the next event: the compact launcher showed each key's hits one key late (QEMU,
    /// 2026-12-19). A change, never a debt that stays: a motion layer without a place stays
    /// unpainted (`motion_paint_owed`), and a pulse for it would ask the next one forever.
    pub(super) fn tail_owed(&self, in_flight: bool) -> bool {
        !in_flight
            && self.pending.is_empty()
            && !self.tree_dirty
            && (self.motion_rows.is_some() || self.fills_owed() || self.motion_dirty)
    }

    /// A present or a motion frame left: the pending pulse's hop ends (`band.rs`).
    pub(super) fn motion_answered(&mut self) {
        if let Some(line) = self.motion_hops.answered(nsec_now()) {
            say_motion(line);
        }
    }
}

/// The episode's line (RFC-0108 §hops): times and counts, no verdict — the pulse → sent hop,
/// the wake-ups, the raster per frame and its rows, the damage per present, the tokens that ran
/// (TASK-0351 P15: where a transition frame's time goes).
fn say_motion(e: nexus_ux_budgets::chains::Episode) {
    let mut names = alloc::string::String::new();
    for t in animation::MotionToken::ALL {
        if e.tokens & (1 << (t as u32)) != 0 {
            if !names.is_empty() {
                names.push(',');
            }
            names.push_str(t.name());
        }
    }
    raw_marker(&alloc::format!(
        "apphost: hops motion (pulse>sent={}/{}/{} ticks={} paint_us={}/{} rows={} px={} tokens={names})",
        e.mean_us, e.max_us, e.frames, e.ticks, e.paint_mean_us, e.paint_max_us, e.rows, e.px
    ));
}
