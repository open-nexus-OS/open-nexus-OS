// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: windowd compositor runtime — a client surface's declared layers (RFC-0109) taken
//! in: the STRUCTURE (`OP_SURFACE_TREE`, kept for the surface's next present when it fits the
//! surface) and the MOTION (`OP_SURFACE_MOTION`, in effect at once), each from the surface's own
//! client only — a motion layer naming a token outside the curated set refuses the structure
//! whole (TASK-0354 P2); and a present's damage — onto the screen where it shows (the frames
//! sample the app's own buffer, RFC-0114: nothing is copied). The state and the geometry are `crate::layer_geometry` (host-tested); the encode is
//! `surface_layers_encode`. windowd runs no scroll physics and decides no hover (ADR-0076).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the geometry in `crate::layer_geometry`; the handlers on the QEMU lanes.

use super::surface_layers_encode as encode;
use super::*;
use crate::damage_origin::{origins, region_key, Changed};
use crate::layer_geometry::{owns, store_damage_each, StoreLayer};
pub(crate) use crate::layer_geometry::{SurfaceLayers, TreeChange};
use nexus_display_proto::surface_layers::{self as proto, SurfaceMotion, SurfaceTree};

/// Which surface a frame names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Desktop,
    App(usize),
}

impl DisplayServerRuntime {
    /// The surface a frame names, when its sender owns it — identity is the kernel's sender id
    /// captured at the surface's create, never the payload's surface id alone.
    fn layers_owner(&self, surface_id: u32, sender_sid: u64) -> Option<Owner> {
        let (owner, owner_sid) = if self.desktop_surface_id == Some(surface_id) {
            (Owner::Desktop, self.desktop_owner_sid)
        } else {
            let idx = self.app_index_by_surface(surface_id)?;
            (Owner::App(idx), self.apps[idx].owner_sid)
        };
        owns(owner_sid, sender_sid).then_some(owner)
    }

    /// Whether `sender_sid` may present into surface `id`: it owns the surface — the desktop's
    /// or a window's, the one a window is replacing included (a late present there is stale and
    /// its owner is told). Identity is the kernel's sender id: a present naming another app's
    /// surface — a dead compositor's ids come back in its successor (RFC-0112) — is refused.
    pub(crate) fn presents_into(&self, id: u32, sender_sid: u64) -> bool {
        self.surface_owner_sid(id).is_some_and(|owner_sid| owns(owner_sid, sender_sid))
    }

    /// The kernel id surface `id`'s owner had at its create — the desktop's or a window's, the
    /// one a window is replacing included. `None`: no window holds such a surface.
    pub(super) fn surface_owner_sid(&self, id: u32) -> Option<u64> {
        if self.desktop_surface_id == Some(id) {
            Some(self.desktop_owner_sid)
        } else if self.buffers.desktop_retiring == Some(id) {
            Some(self.buffers.desktop_retiring_owner)
        } else {
            let mut slots = self.apps.iter();
            let slot = slots.find(|a| a.surface_id == Some(id) || a.retiring == Some(id));
            slot.map(|a| a.owner_sid)
        }
    }

    fn surface_layers_mut(&mut self, owner: Owner) -> &mut SurfaceLayers {
        match owner {
            Owner::Desktop => &mut self.desktop_layers,
            Owner::App(idx) => &mut self.apps[idx].layers,
        }
    }

    /// `OP_SURFACE_TREE`: the surface's structure, kept for its next present when it fits the
    /// surface as that present leaves it (RFC-0109; another geometry may be staged, ADR-0119);
    /// refused whole otherwise — the last valid structure stays.
    pub(crate) fn handle_surface_tree(&mut self, frame: &[u8], sender_sid: u64) {
        let mut tree = SurfaceTree::EMPTY;
        let Some(surface_id) = proto::decode_surface_tree(frame, &mut tree) else { return };
        let Some(owner) = self.layers_owner(surface_id, sender_sid) else { return };
        let Some((width, height, rows, store_w)) = self.client_surfaces.tree_geometry(surface_id)
        else {
            return;
        };
        let checked = proto::validate_tree(&tree, width, height, rows, store_w);
        let layers = self.surface_layers_mut(owner);
        // A motion layer's curve is a curated token's (TASK-0354 P2): another is refused whole.
        if checked.is_ok() && !crate::motion_geometry::tokens_known(&tree) {
            crate::compositor::frame_causes::layers_refused();
            if layers.first_refusal() {
                let _ = debug_println(&alloc::format!(
                    "windowd: surface tree refused (id={surface_id} reason=UnknownMotionToken)"
                ));
            }
            return;
        }
        match checked {
            Ok(()) => {
                layers.stage(tree);
                self.client_surfaces.note_tree(surface_id);
            }
            Err(why) => {
                crate::compositor::frame_causes::layers_refused();
                if layers.first_refusal() {
                    let _ = debug_println(&alloc::format!(
                        "windowd: surface tree refused (id={surface_id} reason={why:?})"
                    ));
                }
            }
        }
    }

    /// `OP_SURFACE_MOTION`: the surface's offsets and washes, in effect at once — the next frame
    /// composes them (owed, naming no damage: the planner redraws what moved).
    pub(crate) fn handle_surface_motion(&mut self, frame: &[u8], sender_sid: u64) {
        let mut motion = SurfaceMotion::default();
        let Some(surface_id) = proto::decode_surface_motion(frame, &mut motion) else { return };
        let Some(owner) = self.layers_owner(surface_id, sender_sid) else { return };
        let layers = self.surface_layers_mut(owner);
        // A motion may name a structure still waiting for its present.
        match proto::validate_motion(&motion, &layers.latest_tree()) {
            Ok(()) => {
                layers.motion = motion;
                self.owe_frame();
            }
            Err(why) => {
                crate::compositor::frame_causes::layers_refused();
                if layers.first_refusal() {
                    let _ = debug_println(&alloc::format!(
                        "windowd: surface motion refused (id={surface_id} reason={why:?})"
                    ));
                }
            }
        }
    }

    /// A present's damage (RFC-0109) onto the screen — a base row where the surface shows it, a
    /// band's rows in its scroll layer's viewport, the whole surface for a new structure or a
    /// present naming nothing. `idx`: the window's slot (`None`: the desktop, whose changes also
    /// stale every window's blur above them); `place`: where the scene draws the surface
    /// (`surface_place` — never the window's halo rectangle).
    pub(crate) fn present_damage(
        &mut self,
        surface: &crate::client_surface::ClientSurface,
        rects: &[nexus_display_proto::client_surface::DamageRect],
        change: TreeChange,
        idx: Option<usize>,
        place: crate::surface_place::SurfacePlace,
    ) {
        let layers = idx.map_or(self.desktop_layers, |i| self.apps[i].layers);
        let base_h = u32::from(surface.height);
        let display = (self.mode.width, self.mode.height);
        // RFC-0121: the desktop's body is drawn where its ink is — said on each change.
        if idx.is_none() && change.ink {
            let base = (u32::from(surface.width).min(display.0), base_h.min(display.1));
            let _ = debug_println(&crate::body_ink::line(layers.tree.ink(), base));
        }
        // Each rectangle goes with its origin (RFC-0101 §8): the layer of this surface that
        // draws the change, as `damage_origin::origins` names it.
        let owner = idx.map_or(encode::DESKTOP_OWNER, |i| self.window_key(i));
        let queue = |rt: &mut Self, r: (u32, u32, u32, u32), key: u32, cause: Cause| {
            // Where the scene draws these pixels, cut at the frame and the display.
            if let Some((x0, y0, w, h)) = place.on_screen(r, display) {
                let dr = DamageRect { x: x0, y: y0, width: w, height: h };
                rt.queue_dirty_rect(dr, Origin::of(key, cause));
                if idx.is_none() {
                    rt.invalidate_blur_over(dr, None);
                }
            }
        };
        // The scene's bar strip over the windows (pass 2b): the desktop's, outside the greeter,
        // unless a lifted page sheet of its base holds the bar already.
        let strip = (
            u32::from(surface.width).min(display.0),
            super::SHELL_TOPBAR_H.min(base_h.min(display.1)),
        );
        let bar = idx.is_none()
            && !self.greeter_active()
            && !crate::motion_geometry::bar_in_a_lifted_region(
                &layers.tree,
                self.desktop_lift(),
                strip,
            );
        let named = |rt: &mut Self, changed: Changed, cause: Cause| {
            origins(&layers, owner, changed, bar, |key, r| queue(rt, r, key, cause));
        };
        let whole = (0, 0, u32::MAX, u32::MAX);
        if rects.is_empty() || change.whole {
            named(self, Changed::Base(whole), Cause::PresentWhole);
        }
        // TASK-0351 P15 / TASK-0354 P2: a region that moved damages where it was and is, a region
        // or a motion layer that came or went where it is or was — never the whole surface. A
        // region still there draws its own change; what went is no layer: its origin is unknown.
        // On the GPU path such a structure change names no rectangle (TASK-0351 P6/P15): the
        // present carries the layers, and the planner damages every layer that came, went or is
        // drawn otherwise by its key — a whole-screen `moved-region` of key 0 made every glass
        // blur again. The CPU path keeps the rectangles.
        if self.gpu_composes {
            if !change.rects().is_empty() {
                self.owe_frame();
            }
        } else {
            for (i, r) in change.rects().iter().enumerate() {
                let key = change
                    .region_of(i)
                    .map_or(0, |region| region_key(owner, layers.region_id(region) as usize));
                queue(self, *r, key, Cause::MovedRegion);
            }
        }
        for (k, s) in layers.tree.scrolls().iter().enumerate() {
            if change.bands & (1 << k) != 0 {
                let viewport = (u32::from(s.vx), u32::from(s.vy), u32::from(s.vw), u32::from(s.vh));
                named(self, Changed::Store(StoreLayer::Scroll(k), viewport), Cause::Band);
            }
        }
        for r in rects {
            let (x, y, w, h) =
                (u32::from(r.x), u32::from(r.y), u32::from(r.width), u32::from(r.height));
            if y < base_h {
                let base = (x, y, w, (y + h).min(base_h) - y);
                named(self, Changed::Base(base), Cause::PresentRect);
            }
            if y + h > base_h {
                let top = y.max(base_h);
                store_damage_each(&layers, (x, top, w, y + h - top), |layer, view| {
                    let cause = match layer {
                        StoreLayer::Scroll(_) => Cause::Band,
                        StoreLayer::Motion(_) => Cause::PresentRect,
                    };
                    named(self, Changed::Store(layer, view), cause);
                });
            }
        }
    }
}
