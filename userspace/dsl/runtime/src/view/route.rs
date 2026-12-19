// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: where an interaction GOES — the `View`'s routing surface, split out
//! of `view.rs` under the structure ratchet (TASK-0077B P2b).
//!
//! `interact.rs` answers "what did the pointer land on"; this answers "and then
//! what happens": the hit handler's action is dispatched, navigated, or — for a
//! two-way bind — turned into a value by the rule the handler carries
//! (`crate::bind`) and committed through the one store mutation path. Hover is
//! here too because it is the same hit-test without the action: presentation
//! only, no dispatch, no re-layout.
//!
//! `view.rs` keeps mounting, emission, dispatch and navigation.
//!
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `dsl_goldens::scenes`, `dsl_apps_conformance::shell_control_center`

use super::{Damage, RtError, ScrollLayerView, View};
use crate::bind;
use crate::interact::{self, HandlerAction};
use crate::{DeviceEnv, EffectHost, LocaleSource};
use nexus_theme_tokens::Tokens;

impl View<'_> {
    /// Routes a pointer event: finds the innermost handler for `trigger`
    /// (an interned symbol name, e.g. "Tap") containing the point and
    /// dispatches its captured target. Returns the damage, or `None` if
    /// nothing was hit.
    ///
    /// # Errors
    /// Runtime errors from the dispatch.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        boxes: &[nexus_layout::LayoutBox],
        trigger: &str,
        x: nexus_layout_types::FxPx,
        y: nexus_layout_types::FxPx,
    ) -> Result<Option<Damage>, RtError> {
        self.pointer_scrolled(tokens, device, locale, host, boxes, trigger, x, y, &[])
    }

    /// [`Self::pointer`] over the page's scroll layers (`layers`: each layer's viewport and
    /// offset, RFC-0109 — see `interact::hit_scrolled`).
    ///
    /// # Errors
    /// Runtime errors from the dispatch.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_scrolled(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        boxes: &[nexus_layout::LayoutBox],
        trigger: &str,
        x: nexus_layout_types::FxPx,
        y: nexus_layout_types::FxPx,
        layers: &[ScrollLayerView],
    ) -> Result<Option<Damage>, RtError> {
        let Some(trigger_sym) =
            self.runtime.symbols().iter().position(|s| s == trigger).map(|i| i as u32)
        else {
            return Ok(None);
        };
        let confine = self.modal_confine();
        let Some(hit) =
            interact::hit_scrolled(&self.handlers, boxes, trigger_sym, x, y, layers, confine)
        else {
            // TASK-0074 D3, the backdrop rule: a Tap inside the topmost
            // modal's LAYER that no handler takes is a tap on its backdrop —
            // the layer's own `on Dismiss` fires (reason Backdrop). A modal
            // that must not close that way absorbs the tap itself
            // (`on Tap -> dispatch(Noop)` on the layer), the ordinary
            // PickerSheet pattern. Points outside the layer's box (nothing
            // lies there while it is full-bleed) stay dead.
            if trigger == "Tap" {
                if let Some(top) = self.overlays.top_modal() {
                    let inside = boxes
                        .iter()
                        .find(|b| b.node_id == top.box_id)
                        .is_some_and(|b| point_in(b.rect, x, y));
                    if inside {
                        let path = top.path.clone();
                        return self.dismiss_at(
                            tokens,
                            device,
                            locale,
                            host,
                            &path,
                            crate::overlay::DismissReason::Backdrop,
                        );
                    }
                }
            }
            return Ok(None);
        };
        // The instance the hit handler belongs to (TASK-0077B P1): a tap inside
        // a keyed collection item acts on THAT item's state.
        let instance = hit.entry.instance;
        match hit.entry.action.clone() {
            HandlerAction::Dispatch { event, case, payload } => self
                .dispatch_in(instance, tokens, device, locale, host, event, case, payload)
                .map(Some),
            HandlerAction::Navigate { path } => {
                self.navigate(tokens, device, locale, &path).map(Some)
            }
            // The handler carries its own derivation (IR v1.8): a Toggle's flip
            // and a Slider's fraction are the same rule applied to different
            // data, not two arms here.
            HandlerAction::Bind { store, path, value } => self.write_bound(
                tokens,
                device,
                locale,
                store,
                instance,
                &path,
                value,
                &bind::Interaction::Point { rect: hit.rect, x: hit.x, y: hit.y },
            ),
        }
    }

    /// Applies a bind rule and commits the value it produces.
    ///
    /// A rule that cannot produce a value for this interaction writes NOTHING
    /// and reports no damage — never a default, never the current value
    /// re-written (`bind::next_value`).
    ///
    /// # Errors
    /// Runtime errors from the write/re-emission.
    #[allow(clippy::too_many_arguments)]
    fn write_bound(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        store: u32,
        instance: u64,
        path: &[u32],
        value: nexus_dsl_ir::ui_ir_capnp::BindValue,
        at: &bind::Interaction,
    ) -> Result<Option<Damage>, RtError> {
        let current = self.runtime.read_binding(store, instance, path).cloned();
        let Some(next) = bind::next_value(value, current.as_ref(), at) else {
            return Ok(None);
        };
        let changes = self.runtime.write_binding(store, instance, path, next)?;
        self.apply_changes(tokens, device, locale, &changes).map(Some)
    }

    /// Presentation-only hit-test: the pre-order box id (`LayoutBox::node_id`)
    /// of the innermost `trigger` handler under (x, y), without running its
    /// action. This is the HOVER anchor — the host tracks it and blends the
    /// interaction wash at paint time (no store dispatch, no re-layout).
    #[must_use]
    pub fn hover_box_id(
        &self,
        boxes: &[nexus_layout::LayoutBox],
        trigger: &str,
        x: nexus_layout_types::FxPx,
        y: nexus_layout_types::FxPx,
    ) -> Option<usize> {
        self.hover_box_id_scrolled(boxes, trigger, x, y, &[])
    }

    /// Dispatches the FIRST handler bound to `trigger` WITHOUT a hit-test —
    /// for container-scoped events that are not pointer positions (e.g.
    /// `EndReached` when the scroll offset nears the content end, or a
    /// paged track's `PageChange`: the viewport fired it, no pixel was
    /// "hit"). Returns the damage, `None`
    /// when the page declares no such handler.
    ///
    /// # Errors
    /// Runtime errors from the dispatch.
    pub fn fire_trigger(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        trigger: &str,
    ) -> Result<Option<Damage>, RtError> {
        let Some(trigger_sym) =
            self.runtime.symbols().iter().position(|s| s == trigger).map(|i| i as u32)
        else {
            return Ok(None);
        };
        let Some(entry) = self
            .handlers
            .iter()
            .find(|(_, e)| e.trigger == trigger_sym)
            .map(|(_, e)| e.action.clone())
        else {
            return Ok(None);
        };
        match entry {
            HandlerAction::Dispatch { event, case, payload } => {
                self.dispatch(tokens, device, locale, host, event, case, payload).map(Some)
            }
            HandlerAction::Navigate { path } => {
                self.navigate(tokens, device, locale, &path).map(Some)
            }
            HandlerAction::Bind { .. } => Ok(None),
        }
    }

    /// Dispatches `trigger`'s handler on the box `box_id` WITHOUT a hit-test — a gesture that
    /// began on that box keeps reporting to it wherever the pointer goes (RFC-0095: a drag's
    /// `DragMove`/`DragEnd` reach the node that took its `DragStart`, even when the pointer has
    /// left it or the layout moved it). `None` when the box declares no such handler (it left
    /// the scene); a keyed item's handler acts on that item's state.
    ///
    /// # Errors
    /// Runtime errors from the dispatch.
    pub fn fire_on_box(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        box_id: usize,
        trigger: &str,
    ) -> Result<Option<Damage>, RtError> {
        let Some(trigger_sym) =
            self.runtime.symbols().iter().position(|s| s == trigger).map(|i| i as u32)
        else {
            return Ok(None);
        };
        let Some((instance, action)) = self
            .handlers
            .iter()
            .find(|(b, e)| *b == box_id && e.trigger == trigger_sym)
            .map(|(_, e)| (e.instance, e.action.clone()))
        else {
            return Ok(None);
        };
        match action {
            HandlerAction::Dispatch { event, case, payload } => self
                .dispatch_in(instance, tokens, device, locale, host, event, case, payload)
                .map(Some),
            HandlerAction::Navigate { path } => {
                self.navigate(tokens, device, locale, &path).map(Some)
            }
            // A bind is a value from a point; a gesture names no point of its own.
            HandlerAction::Bind { .. } => Ok(None),
        }
    }

    /// The control under the press at (`x`, `y`) whose two-way bind reads the pointer's place on
    /// its track (a slider): the `Tap` hit a press takes there. A drag that began on it keeps
    /// writing the value ([`Self::drag_track`]). Confined like every pointer hit.
    #[must_use]
    pub fn track_at(
        &self,
        boxes: &[nexus_layout::LayoutBox],
        x: nexus_layout_types::FxPx,
        y: nexus_layout_types::FxPx,
        layers: &[ScrollLayerView],
    ) -> bool {
        self.track_hit(boxes, x, y, layers).is_some()
    }

    /// The track bind a press at (`x`, `y`) lands on: the bind, its box, and the press in the
    /// box's own space.
    fn track_hit(
        &self,
        boxes: &[nexus_layout::LayoutBox],
        x: nexus_layout_types::FxPx,
        y: nexus_layout_types::FxPx,
        layers: &[ScrollLayerView],
    ) -> Option<(u32, u64, alloc::vec::Vec<u32>, nexus_layout_types::Rect, nexus_layout_types::FxPx)>
    {
        let sym = self.runtime.symbols().iter().position(|s| s == "Tap").map(|i| i as u32)?;
        let confine = self.modal_confine();
        let hit = interact::hit_scrolled(&self.handlers, boxes, sym, x, y, layers, confine)?;
        match &hit.entry.action {
            HandlerAction::Bind {
                store,
                path,
                value: nexus_dsl_ir::ui_ir_capnp::BindValue::TrackFraction,
            } => Some((*store, hit.entry.instance, path.clone(), hit.rect, hit.x)),
            _ => None,
        }
    }

    /// A press held since `start` on a track control, the pointer now at `x` (surface pixels):
    /// the bound value follows the pointer along the track the press hit — the same rule a tap
    /// applies (`bind::next_value`), so a drag and a tap at one point agree, and a pointer past
    /// either end holds that end. `None` when the press hit no track control or the value did
    /// not move.
    ///
    /// # Errors
    /// Runtime errors from the write/re-emission.
    #[allow(clippy::too_many_arguments)]
    pub fn drag_track(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        boxes: &[nexus_layout::LayoutBox],
        start: (nexus_layout_types::FxPx, nexus_layout_types::FxPx),
        x: nexus_layout_types::FxPx,
        layers: &[ScrollLayerView],
    ) -> Result<Option<Damage>, RtError> {
        let Some((store, instance, path, rect, start_x)) =
            self.track_hit(boxes, start.0, start.1, layers)
        else {
            return Ok(None);
        };
        // The pointer's travel since the press, in the box's own space.
        let at = nexus_layout_types::FxPx::new(start_x.0.saturating_add(x.0 - start.0 .0));
        let rule = nexus_dsl_ir::ui_ir_capnp::BindValue::TrackFraction;
        let point = bind::Interaction::Point { rect, x: at, y: start.1 };
        let current = self.runtime.read_binding(store, instance, &path).cloned();
        if bind::next_value(rule, current.as_ref(), &point) == current {
            return Ok(None);
        }
        self.write_bound(tokens, device, locale, store, instance, &path, rule, &point)
    }

    /// [`Self::hover_box_id`] over the page's scroll layers (RFC-0109).
    #[must_use]
    pub fn hover_box_id_scrolled(
        &self,
        boxes: &[nexus_layout::LayoutBox],
        trigger: &str,
        x: nexus_layout_types::FxPx,
        y: nexus_layout_types::FxPx,
        layers: &[ScrollLayerView],
    ) -> Option<usize> {
        let trigger_sym =
            self.runtime.symbols().iter().position(|s| s == trigger).map(|i| i as u32)?;
        let confine = self.modal_confine();
        interact::hit_scrolled(&self.handlers, boxes, trigger_sym, x, y, layers, confine)
            .map(|h| h.box_id)
    }

    /// TASK-0074 D3: fires the topmost modal's `on Dismiss` (ESC). `None` when
    /// no modal is open — ESC then changes nothing, by contract: there is no
    /// second "Escape drops focus" path.
    ///
    /// # Errors
    /// Runtime errors from the dispatch.
    pub fn dismiss_top(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        reason: crate::overlay::DismissReason,
    ) -> Result<Option<Damage>, RtError> {
        let Some(path) = self.overlays.top_modal().map(|e| e.path.clone()) else {
            return Ok(None);
        };
        self.dismiss_at(tokens, device, locale, host, &path, reason)
    }

    /// Fires the `on Dismiss` handler of the kinded overlay at `path` (the
    /// modal's ESC/backdrop, a transient's timeout). The handler is the ONE
    /// mutation path: the runtime dispatches, the reducer decides, the layer
    /// leaves when the state that emitted it changes. `None` when the scene
    /// holds no such layer or it declares no handler (the NX0413 lint makes
    /// that a compile error).
    ///
    /// # Errors
    /// Runtime errors from the dispatch.
    pub fn dismiss_at(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        host: &mut dyn EffectHost,
        path: &[u32],
        reason: crate::overlay::DismissReason,
    ) -> Result<Option<Damage>, RtError> {
        let Some(sym) =
            self.runtime.symbols().iter().position(|s| s == "Dismiss").map(|i| i as u32)
        else {
            return Ok(None);
        };
        if self.overlays.at_path(path).is_none() {
            return Ok(None);
        }
        let Some((instance, action)) = self
            .handlers
            .iter()
            .find(|(_, e)| e.trigger == sym && e.path == path)
            .map(|(_, e)| (e.instance, e.action.clone()))
        else {
            return Ok(None);
        };
        self.last_dismiss = Some(reason);
        match action {
            HandlerAction::Dispatch { event, case, payload } => self
                .dispatch_in(instance, tokens, device, locale, host, event, case, payload)
                .map(Some),
            HandlerAction::Navigate { path } => {
                self.navigate(tokens, device, locale, &path).map(Some)
            }
            HandlerAction::Bind { .. } => Ok(None),
        }
    }

    /// Writes text into the innermost Change-bound field containing (x, y)
    /// (the host/OS text-input entry point until focus lands).
    ///
    /// # Errors
    /// Runtime errors from the write/emission.
    // reason: host text-input entry point — args are the ambient environments
    // (tokens/device/locale), the layout, the point and the text payload.
    #[allow(clippy::too_many_arguments)]
    pub fn text_input(
        &mut self,
        tokens: &dyn Tokens,
        device: &dyn DeviceEnv,
        locale: &dyn LocaleSource,
        boxes: &[nexus_layout::LayoutBox],
        x: nexus_layout_types::FxPx,
        y: nexus_layout_types::FxPx,
        text: &str,
    ) -> Result<Option<Damage>, RtError> {
        let Some(trigger_sym) =
            self.runtime.symbols().iter().position(|s| s == "Change").map(|i| i as u32)
        else {
            return Ok(None);
        };
        let Some(hit) = interact::hit(&self.handlers, boxes, trigger_sym, x, y) else {
            return Ok(None);
        };
        let HandlerAction::Bind { store, path, value } = hit.entry.action.clone() else {
            return Ok(None);
        };
        let instance = hit.entry.instance;
        self.write_bound(
            tokens,
            device,
            locale,
            store,
            instance,
            &path,
            value,
            &bind::Interaction::Text(text),
        )
    }
}

/// Point-in-rect in surface space (the layer's box is never scrolled).
fn point_in(
    rect: nexus_layout_types::Rect,
    x: nexus_layout_types::FxPx,
    y: nexus_layout_types::FxPx,
) -> bool {
    x >= rect.x && y >= rect.y && x < rect.x + rect.width && y < rect.y + rect.height
}
