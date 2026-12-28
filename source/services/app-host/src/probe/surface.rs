// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the surface as the event loop holds it — its id, its buffer, its presents — and the
//! app's half of the resize conversation (ADR-0119): a rect windowd asks for reaches the model at
//! once and is answered with one frame, in place when the buffer holds the size
//! (`crate::resize_answer`), else on a surface made anew.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `crate::resize_answer` host tests; `apphost: resized` on the QEMU lanes
//! ADR: docs/adr/0119-a-window-is-resized-by-a-conversation-the-frame-follows-the-pointer-the-app-answers-the-latest-size.md
//!
//! INVARIANT: after a resize in place the app's state is what it is after a re-create at that
//! size, but for the surface's id, its seq, its mapping and the present in flight: every pixel of
//! base and store is painted again, and windowd holds no structure of it before the next one sent.

use super::surface_mem::SurfaceMem;
use super::*;
use crate::resize_answer::{in_place, Asked};
use nexus_display_proto::surface_layers::SurfaceTree;

/// The app's surface.
pub(super) struct Surface {
    pub(super) id: u32,
    pub(super) mem: SurfaceMem,
    /// The last present's number (windowd takes them strictly in order, per surface).
    pub(super) seq: u32,
    /// A present waits for its ack: the next frame waits with it.
    pub(super) in_flight: bool,
    /// RFC-0112: the compositor died with it, and it is made again with the next one.
    pub(super) lost: bool,
    /// windowd refused to make it anew: there is none until it asks for a size again.
    pub(super) refused: bool,
    pub(super) size: (u32, u32),
    /// The rows the page keeps clear at its top.
    pub(super) safe_top: u32,
}

/// Why no surface can be made any more: the app ends.
pub(super) enum Ended {
    /// The window was closed on purpose.
    Closed,
    Refused(&'static str),
}

/// What a create may bring along: a rect and a region that came before its answer.
pub(super) type Along<'a> = (&'a mut Option<Asked>, &'a mut Option<boot::RegionPush>);

impl Surface {
    pub(super) fn new((id, mem): (u32, SurfaceMem), size: (u32, u32), safe_top: u32) -> Self {
        let (seq, in_flight) = (1, false);
        Self { id, mem, seq, in_flight, lost: false, refused: false, size, safe_top }
    }

    /// Whether there is one to show something on.
    pub(super) fn live(&self) -> bool {
        !self.lost && !self.refused
    }

    /// windowd asks for a size (the compositor owns geometry): the page is laid out for it, and
    /// the next frame answers. `true`: that frame needs a surface made anew.
    pub(super) fn asked(&mut self, rect: Asked, client: &KernelClient, dsl: &mut DslApp) -> bool {
        // The safe area rides the SAME frame as the size, so a maximize never shows one without
        // the other.
        let inset = u32::from(rect.inset);
        let mut changed = inset != self.safe_top;
        if changed {
            self.safe_top = inset;
            dsl.apply_safe_area_top(inset);
        }
        let size = (u32::from(rect.w), u32::from(rect.h));
        if size.0 > 0 && size.1 > 0 && size != self.size {
            self.size = size;
            dsl.resize(size.0, size.1);
            changed = true;
        }
        if rect.remake() || !self.live() {
            return true;
        }
        if !changed {
            dsl.answer_unchanged(self.id);
            return false;
        }
        dsl.cut_ghosts("resize");
        if !self.fit(dsl, true) {
            return true;
        }
        // The field moved with the page: windowd holds where it is (the on-screen keyboard, a
        // composition).
        dsl.reannounce_text_focus(client, self.id);
        false
    }

    /// The page's store outgrew the surface's rows: the surface takes more of its buffer, what
    /// it holds stays. `true`: the buffer has no more, the surface is made anew.
    pub(super) fn store_grew(&mut self, dsl: &mut DslApp) -> bool {
        !self.live() || !self.fit(dsl, false)
    }

    /// The geometry the page asks for, for the next frame to commit. `false`: past the buffer.
    fn fit(&mut self, dsl: &mut DslApp, resized: bool) -> bool {
        let plan = dsl.plan_for_create();
        let Some(g) = in_place(self.id, self.size, (plan.rows, plan.width), self.mem.room()) else {
            return false;
        };
        dsl.take_geometry(g, plan, resized);
        true
    }

    /// The surface is made anew (RFC-0114: a new buffer from gpud, the old one unmapped once the
    /// new one is here; windowd shows the old surface's last frame until the new one presents),
    /// then the structure and a full present. `store_only`: at the same size, because the store
    /// outgrew it — then what was drawn comes over.
    pub(super) fn make_anew(
        &mut self,
        (client, events): (&KernelClient, &KernelClient),
        (win, resizable): (&WindowIntent, bool),
        dsl: &mut DslApp,
        store_only: bool,
        (pending_rect, last_region): Along<'_>,
    ) -> Result<(), Ended> {
        dsl.cut_ghosts("recreate");
        let plan = dsl.plan_for_create();
        let held = band::StorePlan { rows: dsl.store_rows, width: dsl.store_w };
        let t0 = nsec_now();
        // A lost surface died with its compositor, a refused one never was: nothing to destroy.
        let had_one = self.live();
        if had_one {
            let _ = send_wait(client, &wire::encode_surface_destroy(self.id));
        }
        let mut late_region: Option<boot::RegionPush> = None;
        let made = boot::create_surface(
            (client, events),
            (self.size, win, resizable),
            dsl,
            plan,
            (pending_rect, &mut late_region),
        );
        if let Some(r) = late_region.take() {
            let _ = dsl.apply_region(r.hour_fmt, &r.locale, &r.tz, &r.keymap);
            *last_region = Some(r);
        }
        let (id, mut mem) = match made {
            Ok(made) => made,
            // The compositor went (again): the rejoin waits for the next one.
            Err(boot::CreateFailed::Gone) => {
                self.lost = true;
                return Ok(());
            }
            Err(boot::CreateFailed::Closed) => return Err(Ended::Closed),
            // No window any more — the launch's fail-closed rule.
            Err(boot::CreateFailed::Refused(m)) if self.lost => return Err(Ended::Refused(m)),
            Err(boot::CreateFailed::Refused(m)) => {
                raw_marker(m);
                self.refused = true;
                return Ok(());
            }
        };
        // Only the store grew, at the same size: what was drawn comes over.
        let carried = (store_only && had_one).then(|| mem.carry_from(&self.mem)).flatten();
        (self.id, self.mem) = (id, mem);
        dsl.set_surface_id(id);
        // The new surface declares its layers anew (windowd cleared them).
        (dsl.tree_dirty, dsl.motion_dirty) = (true, true);
        // The fresh surface's seq restarts at 0 on the windowd side (strict last_seq+1): ours
        // too, or the next present is rejected BAD_SEQ.
        (self.seq, self.in_flight) = (0, false);
        match carried {
            Some(rows) => dsl.carried = Some(rows), // the pending change stays
            None => dsl.pending.whole(),            // everything, anew
        }
        // windowd routes no key to a surface that did not claim the focus: the old one's is gone.
        dsl.reannounce_text_focus(client, id);
        self.refused = false;
        if core::mem::take(&mut self.lost) {
            raw_marker("apphost: surface re-created");
        } else {
            dsl.say_resized(store_only, held, nsec_now().saturating_sub(t0) / 1000);
        }
        // Fresh surface id: re-arm parked pulses.
        if dsl.anim_active() {
            let _ = client.send(&wire::encode_surface_frame_req(id), Wait::Blocking);
        }
        Ok(())
    }
}

impl DslApp {
    /// The surface's next geometry, inside its buffer: sent right before the structure of the
    /// frame that commits it (`send_tree`), which is due. `resized`: the size or the inset is
    /// another — the store begins at another row, so nothing drawn is where it was.
    fn take_geometry(&mut self, g: wire::SurfaceResize, plan: band::StorePlan, resized: bool) {
        self.created(plan);
        self.geometry = Some(g);
        self.tree_dirty = true;
        if resized {
            self.sent_tree = SurfaceTree::EMPTY;
            self.motion_dirty = true;
            self.carried = None;
            self.pending.whole();
        }
    }

    /// A rect that changed nothing is answered with the geometry the surface has.
    fn answer_unchanged(&mut self, id: u32) {
        let (rows, width) = (self.store_rows, self.store_w);
        let same = in_place(id, (self.w, self.h), (rows, width), (self.w, rows));
        if self.geometry.is_none() {
            self.geometry = same;
        }
        self.tree_dirty = true;
    }

    /// `OP_SURFACE_RESIZE` of the geometry a frame owes, once: windowd stages it, checks the
    /// structure that follows against it and commits both with the present.
    pub(super) fn send_geometry(&mut self, client: &KernelClient) {
        let Some(g) = self.geometry.take() else { return };
        let _ = client.send(&wire::encode_surface_resize(&g), Wait::Blocking);
        // A drag is answered at the frame rate; its line is not.
        let (n, told_ns) = self.in_place_told;
        let now = nsec_now();
        if now.saturating_sub(told_ns) < IN_PLACE_LINE_NS {
            self.in_place_told.0 = n.saturating_add(1);
            return;
        }
        self.in_place_told = (0, now);
        raw_marker(&alloc::format!(
            "apphost: resized in place (w={} h={} rows={} store_w={} unsaid={n})",
            g.width,
            g.height,
            g.rows,
            g.store_w
        ));
    }
}

/// The least time between two `apphost: resized in place` lines.
const IN_PLACE_LINE_NS: u64 = 250_000_000;
