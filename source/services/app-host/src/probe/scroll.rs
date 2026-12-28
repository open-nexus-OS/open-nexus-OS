// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: app-host scroll layers (RFC-0109, ADR-0076). Every top-level `.scroll(...)`
//! container of the page is a scroll layer: its content is drawn once into a virtual band of the
//! surface's store (`probe/band.rs`) and windowd composes it at the offset this module's physics
//! commits — no re-raster per step, ever. One scroll physics per container (the shared
//! `animation::ScrollMomentum`: the wheel's eased impulse, the pager's glide and page lock), the
//! wheel aimed at the layer under the pointer, `EndReached` and the page triggers fired on the
//! container that scrolled (`View::fire_on_box`), the layer views the hit-test and the covered
//! paint read. A layer under a modal box is COVERED: its content is painted into the base at its
//! frozen offset (the box above it then shows), and it takes no wheel. Plus the retained
//! re-layout every model change runs.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the geometry in `nexus-layout` (scroll roots), the band math in
//!   `nexus-display-proto::surface_layers`, the pager decision in `pager_math`; the QEMU lanes.

use super::*;
use nexus_dsl_runtime::interact::ScrollLayerView;

mod paged;
use nexus_scene_raster::ScrollView;
pub(super) use paged::current as told_page;

/// Scroll layers a page may have (the wire's bound): a further container is laid out and hit as
/// a layer at rest, painted in the base.
pub(super) const MAX_SCROLL_LAYERS: usize = nexus_display_proto::surface_layers::MAX_SCROLL_LAYERS;
/// The wheel's fixed step per notch (px) — predictable: N notches scroll N steps.
const STEP_PX: i32 = 72;

/// The time a frame pulse names for the frame it asks for (RFC-0110): when that frame is shown;
/// `None` under a plain pulse.
pub(super) fn frame_time(frame: &[u8]) -> Option<u64> {
    nexus_display_proto::frame_time::decode_surface_frame_at(frame).map(|at| at.target_ns)
}

/// A scroll layer's axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Axis {
    Vertical,
    Horizontal,
    /// Horizontal, the wheel turning whole pages (the launcher pager).
    Paged,
}

/// One scroll layer of the page.
#[derive(Clone, Copy)]
pub(super) struct ScrollLayer {
    /// The container's node id (its content's `LayoutBox::scroll_root`).
    pub(super) root: usize,
    /// The viewport on the surface: x0, y0, x1, y1 (exclusive).
    pub(super) viewport: (i32, i32, i32, i32),
    pub(super) axis: Axis,
    /// The content's length along the axis (positions `0..extent`).
    pub(super) extent: i32,
    /// How far a horizontal layer's content reaches down its viewport (`band_rows`).
    cross: i32,
    /// The offset this layer is composed at (the physics' position, committed as motion).
    pub(super) offset: i32,
    physics: animation::ScrollMomentum,
    last_ns: u64,
    /// A paged layer's track (`scroll/paged.rs`); the physics drives the other axes only.
    track: paged::PagedTrack,
    /// `EndReached` fired for this approach to the end; re-armed by a re-layout.
    end_fired: bool,
    /// A modal box lies over it: painted into the base at its offset, no wheel.
    pub(super) covered: bool,
    /// Its virtual band in the store.
    pub(super) band: super::band::Band,
    /// The flat opaque pixel its band starts from (`band_ground`, TASK-0351 P14): the band is
    /// declared opaque and composed without a blend. `None`: painted from transparent.
    pub(super) ground: Option<nexus_layout_types::Rgba8>,
}

impl ScrollLayer {
    fn new(root: usize, viewport: (i32, i32, i32, i32), axis: Axis, extent: i32) -> Self {
        let config = animation::ScrollConfig::default();
        let mut layer = Self {
            root,
            viewport,
            axis,
            extent,
            cross: viewport.3 - viewport.1,
            offset: 0,
            physics: animation::ScrollMomentum::new(config),
            last_ns: 0,
            track: paged::PagedTrack::default(),
            end_fired: false,
            covered: false,
            band: super::band::Band::default(),
            ground: None,
        };
        layer.physics.set_extent(layer.viewport_len() as f32, extent as f32);
        layer
    }

    pub(super) fn vertical(&self) -> bool {
        self.axis == Axis::Vertical
    }

    /// The viewport's length along the axis.
    pub(super) fn viewport_len(&self) -> i32 {
        let (x0, y0, x1, y1) = self.viewport;
        if self.vertical() {
            y1 - y0
        } else {
            x1 - x0
        }
    }

    /// The rows its band holds: a horizontal band is as tall as its content (capped at the
    /// viewport) — below the content there is nothing to store, the base shows there (the
    /// launcher's pages start at the top of a viewport as tall as the area, board--2026-11-19
    /// T12-30-24: a band of the viewport's height left the launcher no room in the store); a
    /// vertical band spans its viewport.
    pub(super) fn band_rows(&self) -> i32 {
        let vh = self.viewport.3 - self.viewport.1;
        if self.vertical() {
            vh
        } else {
            self.cross.clamp(1, vh.max(1))
        }
    }

    pub(super) fn max_offset(&self) -> i32 {
        (self.extent - self.viewport_len()).max(0)
    }

    /// The layer as the hit-test sees it.
    pub(super) fn hit_view(&self) -> ScrollLayerView {
        let (dx, dy) = if self.vertical() { (0, self.offset) } else { (self.offset, 0) };
        ScrollLayerView { root: self.root, viewport: self.viewport, dx, dy }
    }

    /// The layer painted where the page shows it (a covered layer, flattened into the base).
    pub(super) fn paint_view(&self) -> ScrollView {
        let (dx, dy) = if self.vertical() { (0, self.offset) } else { (self.offset, 0) };
        ScrollView { root: self.root, clip: self.viewport, dx, dy }
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        let (x0, y0, x1, y1) = self.viewport;
        x >= x0 && x < x1 && y >= y0 && y < y1
    }
}

impl super::DslApp {
    /// Rebuilds the page's scroll layers from the retained layout — every top-level scroll
    /// container, in box order, up to the bound — keeping each one's offset, physics and band
    /// across the re-layout (matched by its container's node id), the offset clamped to the new
    /// content. A container past the bound is flattened: its content paints in the base at
    /// identity, clipped to its viewport. Returns whether the set's geometry changed (the store
    /// is planned again).
    pub(super) fn sync_layers(&mut self) -> bool {
        let mut next: [Option<ScrollLayer>; MAX_SCROLL_LAYERS] = [None; MAX_SCROLL_LAYERS];
        let mut n = 0;
        self.flat_views.clear();
        for (bi, b) in self.layout.boxes.iter().enumerate() {
            let nexus_layout_types::Overflow::Scroll(axis) = b.overflow else { continue };
            if b.scroll_root.is_some() || b.rect.width.0 <= 0 || b.rect.height.0 <= 0 {
                continue; // nested in another's content: a clip, not a layer
            }
            let viewport = match b.content_clip {
                Some(c) => (c.x.0, c.y.0, c.x.0 + c.width.0, c.y.0 + c.height.0),
                None => (
                    b.rect.x.0,
                    b.rect.y.0,
                    b.rect.x.0 + b.rect.width.0,
                    b.rect.y.0 + b.rect.height.0,
                ),
            };
            // Inside the base layer (windowd refuses a viewport outside it).
            let (sw, sh) = (self.w as i32, self.h as i32);
            let viewport =
                (viewport.0.max(0), viewport.1.max(0), viewport.2.min(sw), viewport.3.min(sh));
            if viewport.2 <= viewport.0 || viewport.3 <= viewport.1 {
                continue;
            }
            if n >= MAX_SCROLL_LAYERS {
                let root = b.node_id;
                self.flat_views.push(ScrollView { root, clip: viewport, dx: 0, dy: 0 });
                continue;
            }
            let axis = match axis {
                nexus_layout_types::ScrollAxis::Vertical => Axis::Vertical,
                nexus_layout_types::ScrollAxis::Horizontal => Axis::Horizontal,
                nexus_layout_types::ScrollAxis::Paged => Axis::Paged,
            };
            let extent = self.content_extent(b.node_id, viewport, axis);
            let cross = self.content_cross(b.node_id, viewport);
            let mut layer = match self.scroll_layers.iter().flatten().find(|l| l.root == b.node_id)
            {
                Some(old) if old.axis == axis => {
                    let mut l = *old;
                    l.viewport = viewport;
                    l.extent = extent;
                    l
                }
                _ => ScrollLayer::new(b.node_id, viewport, axis, extent),
            };
            if layer.cross != cross {
                // Rows it did not hold are not painted: the band fills again.
                layer.band.valid_len = 0;
            }
            layer.cross = cross;
            layer.physics.set_extent(layer.viewport_len() as f32, extent as f32);
            layer.offset = layer.offset.clamp(0, layer.max_offset());
            layer.end_fired = false;
            if axis == Axis::Paged {
                let pages = crate::pager_math::last_page(layer.max_offset(), layer.viewport_len());
                layer.track.relaid(pages + 1, nsec_now());
            }
            // The ground its rows start from; rows painted on another ground are painted again.
            let ground = crate::band_ground::ground(&self.layout.boxes, bi, viewport);
            if layer.ground != ground {
                let why = crate::band_ground::why(&self.layout.boxes, bi, viewport);
                if let Some(line) = crate::band_ground::note(why) {
                    raw_marker(&line);
                }
                layer.ground = ground;
                layer.band.valid_len = 0;
            }
            // Content that left (the list got shorter) is held no more.
            let end = extent.max(0) as u32;
            layer.band.valid_len =
                layer.band.valid_len.min(end.saturating_sub(layer.band.valid_start));
            next[n] = Some(layer);
            n += 1;
        }
        if !self.flat_views.is_empty() && crate::proof_line::SCROLL_LAYERS_OVER.claim() {
            raw_marker(&alloc::format!(
                "apphost: scroll layers over the bound (dropped={})",
                self.flat_views.len()
            ));
        }
        let geometry = |s: &[Option<ScrollLayer>]| {
            let mut g = [(0usize, (0, 0, 0, 0)); MAX_SCROLL_LAYERS];
            for (slot, l) in g.iter_mut().zip(s.iter().flatten()) {
                *slot = (l.root, l.viewport);
            }
            g
        };
        let changed = geometry(&self.scroll_layers) != geometry(&next);
        // TASK-0351 P14: how many bands start from an opaque ground (composed without a blend)
        // — once per geometry change, never per frame.
        let grounded =
            |s: &[Option<ScrollLayer>]| s.iter().flatten().filter(|l| l.ground.is_some()).count();
        if changed || grounded(&self.scroll_layers) != grounded(&next) {
            raw_marker(&alloc::format!(
                "apphost: scroll bands (n={} grounded={})",
                next.iter().flatten().count(),
                grounded(&next)
            ));
        }
        self.scroll_layers = next;
        self.cover_layers();
        changed
    }

    /// Marks each layer covered when an overlay drawn after it — not its own content — PAINTS
    /// over its viewport (a menu, a sheet, an overlay pane, a modal's backdrop; kinded or bare):
    /// its content then paints in the base, under the overlay, and the band waits. What counts
    /// is what the overlay's subtree paints, never its box: a full-bleed layer that only places
    /// its content (a closed menu's host) covers nothing (`band_math::covered`).
    fn cover_layers(&mut self) {
        let size = (self.w as i32, self.h as i32);
        let overlays = self.view.overlays();
        let painted: alloc::vec::Vec<(usize, crate::motion_math::Span)> = overlays
            .entries()
            .iter()
            .chain(overlays.plain())
            .filter_map(|e| {
                let span = crate::motion_math::subtree_span(self.view.scene(), e.box_id)?;
                let rect =
                    crate::motion_math::paint_extent(&self.layout.boxes, span, size, |id| {
                        self.has_text(id)
                    })?;
                Some((e.box_id, rect))
            })
            .collect();
        for layer in self.scroll_layers.iter_mut().flatten() {
            layer.covered = crate::band_math::covered(layer.root, layer.viewport, &painted);
        }
    }

    /// The content's length along `axis`: how far the boxes of the layer reach past the
    /// viewport's leading edge — a paged track's in whole pages (`pager_math::whole_pages`).
    fn content_extent(&self, root: usize, viewport: (i32, i32, i32, i32), axis: Axis) -> i32 {
        if axis == Axis::Paged {
            let reach = self.content_extent(root, viewport, Axis::Horizontal);
            return crate::pager_math::whole_pages(reach, viewport.2 - viewport.0);
        }
        let mut end = 0;
        for b in self.layout.boxes.iter().filter(|b| b.scroll_root == Some(root)) {
            let reach = if axis == Axis::Vertical {
                b.rect.y.0 + b.rect.height.0 - viewport.1
            } else {
                b.rect.x.0 + b.rect.width.0 - viewport.0
            };
            end = end.max(reach);
        }
        end
    }

    /// How far scroll root `root`'s content reaches down from its viewport's top (px).
    fn content_cross(&self, root: usize, viewport: (i32, i32, i32, i32)) -> i32 {
        self.layout
            .boxes
            .iter()
            .filter(|b| b.scroll_root == Some(root))
            .map(|b| b.rect.y.0 + b.rect.height.0 - viewport.1)
            .max()
            .unwrap_or(0)
    }

    /// The layers as the hit-test sees them.
    pub(super) fn hit_views(&self) -> ([ScrollLayerView; MAX_SCROLL_LAYERS], usize) {
        let mut out =
            [ScrollLayerView { root: 0, viewport: (0, 0, 0, 0), dx: 0, dy: 0 }; MAX_SCROLL_LAYERS];
        let mut n = 0;
        for l in self.scroll_layers.iter().flatten() {
            out[n] = l.hit_view();
            n += 1;
        }
        (out, n)
    }

    /// The views the BASE paints scroll content through, into `out`: each covered layer's (its
    /// content under an overlay, at its offset) and each flattened container's (at identity,
    /// inside its viewport — as the hit-test places it).
    pub(super) fn base_views(&self, out: &mut alloc::vec::Vec<ScrollView>) {
        out.clear();
        out.extend(
            self.scroll_layers.iter().flatten().filter(|l| l.covered).map(|l| l.paint_view()),
        );
        out.extend_from_slice(&self.flat_views);
    }

    /// Where a box's top-left shows on the surface: its layout place, moved by its scroll
    /// layer's offset.
    pub(super) fn on_surface(&self, b: &nexus_layout::LayoutBox) -> (i32, i32) {
        let (x, y) = (b.rect.x.0, b.rect.y.0);
        match b.scroll_root.and_then(|r| self.scroll_layers.iter().flatten().find(|l| l.root == r))
        {
            Some(l) if l.vertical() => (x, y - l.offset),
            Some(l) => (x - l.offset, y),
            None => (x, y),
        }
    }

    /// Whether a box is drawn in a band, not the base: the content of an uncovered layer.
    pub(super) fn in_band(&self, b: &nexus_layout::LayoutBox) -> bool {
        b.scroll_root
            .is_some_and(|r| self.scroll_layers.iter().flatten().any(|l| l.root == r && !l.covered))
    }

    /// Where a wheel notch goes: the topmost uncovered layer under the pointer, else the largest
    /// uncovered one (`band_math::wheel_layer`).
    fn wheel_target(&self) -> Option<usize> {
        let mut layers = [None; MAX_SCROLL_LAYERS];
        for (slot, l) in layers.iter_mut().zip(self.scroll_layers.iter()) {
            *slot = l.map(|l| (l.viewport, l.covered));
        }
        crate::band_math::wheel_layer(&layers, self.pointer)
    }

    /// A wheel notch (`INPUT_KIND_WHEEL`): an impulse into the physics of the layer under the
    /// pointer, a page turn on a pager. The offset is committed as motion — nothing re-rasters.
    /// Returns whether the model changed (a trigger dispatched: the caller repaints).
    pub(super) fn wheel_event(
        &mut self,
        client: &KernelClient,
        surface_id: u32,
        y_raw: u16,
        rx_markers: &mut u32,
    ) -> bool {
        let delta = wire::wheel_delta_from_wire(y_raw);
        if *rx_markers < 40 {
            *rx_markers += 1;
            raw_marker(&alloc::format!("APPHOST: wheel rx n={rx_markers} d={delta}"));
        }
        let Some(k) = self.wheel_target() else { return false };
        let Some(mut layer) = self.scroll_layers[k] else { return false };
        if layer.covered || delta == 0 {
            return false;
        }
        let now = nsec_now();
        let mut turned = false;
        if layer.axis == Axis::Paged {
            if self.paged_wheel(k, delta, now).is_none() {
                return false;
            }
            turned = true;
            let Some(l) = self.scroll_layers[k] else { return false };
            layer = l;
        } else {
            if layer.max_offset() == 0 {
                return false;
            }
            // Linux REL_WHEEL: +1 = wheel UP (away from the user) ⇒ wheel DOWN grows the offset.
            let _ = layer.physics.scroll_wheel((-delta * STEP_PX) as f32);
        }
        if !layer.physics.is_animating() || layer.last_ns == 0 {
            layer.last_ns = now;
        }
        self.scroll_layers[k] = Some(layer);
        // The first eased step answers within this frame; the pulse ticks the rest.
        let mut changed = self.step_layer(k);
        if turned {
            changed |= self.pager_tell(k);
        }
        if self.momentum_active() {
            let _ = client.send(&wire::encode_surface_frame_req(surface_id), Wait::Blocking);
        }
        changed
    }

    /// The frame pulse: every moving layer's physics advances to `at` — the time the frame it
    /// shapes is shown (RFC-0110: the motion on the glass then moves by the time between the
    /// frames shown, cycle 61's judder) — or by its own clock under a plain pulse, and its offset
    /// is committed. Never back in time. Returns whether the model changed (`EndReached`).
    pub(super) fn momentum_tick(&mut self, at: Option<u64>) -> bool {
        let now = at.unwrap_or_else(nsec_now);
        let mut changed = false;
        for k in 0..MAX_SCROLL_LAYERS {
            let Some(mut layer) = self.scroll_layers[k] else { continue };
            if layer.axis == Axis::Paged {
                self.paged_tick(k, now);
                continue;
            }
            if !layer.physics.is_animating() {
                continue;
            }
            let dt = now.saturating_sub(layer.last_ns).min(100_000_000);
            layer.last_ns = layer.last_ns.max(now);
            let _ = layer.physics.tick(dt);
            self.scroll_layers[k] = Some(layer);
            changed |= self.step_layer(k);
        }
        changed
    }

    /// Commits layer `k`'s physics position as its offset (motion), and fires its
    /// `EndReached` once per approach to the content end. Returns whether the model changed.
    fn step_layer(&mut self, k: usize) -> bool {
        let Some(mut layer) = self.scroll_layers[k] else { return false };
        // A paged layer's offset is its track's (`scroll/paged.rs`), never the physics'.
        if layer.axis == Axis::Paged {
            self.rehover();
            return false;
        }
        let pos = (layer.physics.offset_px().max(0)).min(layer.max_offset());
        if pos != layer.offset {
            layer.offset = pos;
            (self.motion_dirty, self.pictures.stale) = (true, true);
        }
        let len = layer.viewport_len();
        let near_end = layer.axis != Axis::Paged
            && layer.max_offset() > 0
            && pos >= layer.max_offset() - len / 2;
        let fire = near_end && !layer.end_fired;
        if fire {
            layer.end_fired = true;
        }
        self.scroll_layers[k] = Some(layer);
        // Content moved under a still pointer: what it hovers may have changed.
        self.rehover();
        fire && self.fire_at(layer.root, "EndReached")
    }

    /// Whether any layer's physics still eases or glides (the loop keeps the pulse armed).
    pub(super) fn momentum_active(&self) -> bool {
        self.scroll_layers.iter().flatten().any(|l| match l.axis {
            Axis::Paged => l.track.gliding(),
            _ => l.physics.is_animating(),
        })
    }

    /// Glides the pager to an absolute page index (the store's `SetPage` dot tap, via the
    /// `svc.shell.scrollToPage` effect). No trigger fires — the store asked for the page.
    pub(super) fn pager_scroll_to(&mut self, page: i32) {
        let Some(k) =
            self.scroll_layers.iter().position(|l| l.is_some_and(|l| l.axis == Axis::Paged))
        else {
            return;
        };
        self.pager_glide_to(k, page, nsec_now());
        self.pager_known(k);
    }

    /// Dispatches the page's declarative `on WindowsChanged` handler (RFC-0086): the
    /// compositor's window set moved, so the shell re-runs its enumerate effect. BY NAME — "the
    /// windows changed" has no pixel to hit-test.
    pub(super) fn fire_windows_changed(&mut self) -> bool {
        self.fire_named("WindowsChanged")
    }

    /// Re-run layout for the CURRENT scene (model changed) and reconcile the scroll layers:
    /// offsets clamp to the new content, the end triggers re-arm, the store follows a new set.
    ///
    /// Returns whether it laid out: a layout that fails is abandoned with its generation and
    /// the boxes on screen stay the retained ones (TASK-0344).
    pub(super) fn relayout_retained(&mut self) -> bool {
        if !self.relayout_in_generation() {
            return false;
        }
        self.ink_stale = true; // RFC-0121: the base's ink follows the new boxes
        self.pictures.stale = true; // RFC-0123: so do the pictures asked for

        // OUTSIDE the generation: the animation driver's Vecs are DURABLE state.
        // Synced inside it, their pushes landed in arena memory the layout two
        // frames later reset under a running fade (ADR-0065 amendment, 2026-10-06).
        self.anim_sync();
        // The store follows a new set at once (arithmetic only), so whatever presents next places
        // the bands where its structure says; a set that outgrew the surface's rows waits for
        // the loop's re-create.
        if self.sync_layers() {
            let plan = self.plan_store();
            self.store_wanted = Some(plan);
        }
        // What the bands hold is redrawn where the change's damage names it (`band::redraw`).
        true
    }

    fn relayout_in_generation(&mut self) -> bool {
        // ADR-0065: THIS is the frame phase. Everything allocated from here to
        // the end of the function comes from the generation arena and is freed
        // wholesale two frames later.
        //
        // The guard sits inside the function rather than at its call sites: one
        // place cannot be forgotten. It also fixes the depth at TWO — a caller
        // may not hold a PREVIOUS layout's memory across more than one
        // `relayout_retained`. Exactly one caller holds one (the damage diff keeps
        // `old_boxes`/`old_texts`), across exactly one.
        #[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
        let generation =
            nexus_service_entry::os::frame_generation(nexus_service_entry::os::Region::Layout);
        let engine = nexus_layout::LayoutEngine::new();
        let layout = match engine.layout_with_viewport(
            self.view.scene(),
            nexus_layout_types::FxPx::new(self.w as i32),
            Some(nexus_layout_types::FxPx::new(self.h as i32)),
            &nexus_text_baked::measure_text::BakedTextMeasure,
        ) {
            Ok(layout) => layout,
            // The guard drops unfinished: the failed layout is abandoned, and the boxes on
            // screen — the retained generation — are never the next layout's to reset.
            Err(why) => {
                if crate::proof_line::LAYOUT_REFUSED.claim() {
                    raw_marker(&alloc::format!("apphost: FAIL layout ({why})"));
                }
                return false;
            }
        };
        self.layout = layout;
        // FRESH, not `clear()`+refill: a buffer kept across frames would be
        // written in generation g+1 and reset underneath it in g+2 (ADR-0065).
        let mut texts = alloc::vec::Vec::new();
        collect_texts(self.view.scene(), &mut 0, &mut texts);
        self.texts = texts;
        // Store-window proof: with `tail(messages, 256)` the resident text run count stays
        // bounded no matter how many pages are loaded. Logged on a new high only (a
        // keystroke's relayout would put typing rhythm into the log).
        if crate::proof_line::SCROLL_TEXTS.raise(self.texts.len()) {
            raw_marker(&alloc::format!("apphost: scroll window texts={}", self.texts.len()));
        }
        // …and ONCE, the detail: content, resolved face and box per run.
        if core::mem::take(&mut self.text_dump_pending) {
            super::paint::collect_dump_text_runs(&self.texts, &self.layout.boxes);
        }
        self.report_frame_arena();
        #[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
        generation.complete();
        true
    }

    /// The lowest row the layout reaches (a layer's content runs far below the surface): the
    /// bound of a damage span in layout coordinates.
    pub(super) fn layout_bottom(&self) -> i32 {
        (self.layout.content_height.0).max(self.h as i32)
    }
}
