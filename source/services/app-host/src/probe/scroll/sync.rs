// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the page's scroll layers after a layout (RFC-0109): which containers are layers,
//! which layer each one was before, what covers them, how far their content reaches.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `nexus_dsl_runtime::follow` (which layer it was), `band_ground`, `band_math`

use super::*;
use nexus_dsl_runtime::follow;

impl crate::probe::DslApp {
    /// Rebuilds the page's scroll layers from the retained layout — every top-level scroll
    /// container, in box order, up to the bound — keeping each one's offset, physics and band
    /// across the re-layout, the offset clamped to the new content. Which layer it was is told by
    /// where the container stands in the page (`nexus_dsl_runtime::follow`), never by its number:
    /// a sidebar that goes moves every number after it. A container past the bound is flattened:
    /// its content paints in the base at identity, clipped to its viewport. Returns whether the
    /// set's geometry changed (the store is planned again).
    pub(in crate::probe) fn sync_layers(&mut self) -> bool {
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
            let here = self.view.scroll_places().iter().find(|p| p.box_id == b.node_id).copied();
            let same = |l: &&ScrollLayer| match (&l.place, here) {
                (Some(was), Some(_)) => {
                    follow(was, &self.scroll_places, self.view.scroll_places()) == Some(b.node_id)
                }
                _ => l.root == b.node_id,
            };
            let mut layer = match self.scroll_layers.iter().flatten().find(same) {
                Some(old) if old.axis == axis => {
                    let mut l = *old;
                    if l.root != b.node_id {
                        // The change named what its old number held: the band fills again.
                        l.root = b.node_id;
                        l.band.valid_len = 0;
                    }
                    l.viewport = viewport;
                    l.extent = extent;
                    l
                }
                _ => ScrollLayer::new(b.node_id, viewport, axis, extent),
            };
            layer.place = here;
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
        // — when a number changes, never per size of a drag.
        let bands = |s: &[Option<ScrollLayer>]| {
            let layers = s.iter().flatten();
            (layers.clone().count(), layers.filter(|l| l.ground.is_some()).count())
        };
        if bands(&self.scroll_layers) != bands(&next) {
            let (n, grounded) = bands(&next);
            raw_marker(&alloc::format!("apphost: scroll bands (n={n} grounded={grounded})"));
        }
        self.scroll_layers = next;
        self.scroll_places.clear();
        self.scroll_places.extend_from_slice(self.view.scroll_places());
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
}
