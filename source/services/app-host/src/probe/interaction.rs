// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! app-host `DslApp` interaction subsystem (pure move out of `main.rs`): body
//! taps + hover hit-testing, the WM resize re-layout, and the material glass
//! layer submission. No behavior change.

use super::*;

/// RFC-0113 §5: the focused field's caret, declared to windowd (which draws and blinks it).
mod text_caret;
/// RFC-0075 text delivery (focus, commit, actions, IME strip) — its own file.
mod text_edit;
mod text_io;
/// TASK-0346 P2: the pointer's caret and selection in the focused field.
mod text_pointer;

/// What a tap actually did — the three cases the single `bool` used to
/// flatten into one, which made an absorbed tap indistinguishable from a
/// coordinate-mapping bug in the boot log.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TapOutcome {
    /// A handler ran and the scene needs repainting.
    Repainted,
    /// A handler ran; nothing on THIS surface changed (a `PanelNoop`-style
    /// absorber, or a control whose effect lands in another service).
    HandledQuietly,
    /// The point resolved to no handler at all — the only case worth a
    /// `tap miss` marker and a handler-box dump.
    NoHandler,
}

impl super::DslApp {
    /// Runs the interpreter's hit-testing for a body tap; on visible
    /// damage re-lays-out + refreshes the text runs. Returns whether a
    /// re-render is needed.
    pub(super) fn tap(
        &mut self,
        x: i32,
        y: i32,
        facts: nexus_display_proto::surface_input::PointerFacts,
    ) -> TapOutcome {
        // The press a drag may grow from (`probe/drag.rs`; windowd's DRAG frames follow), with
        // the press's Ctrl for `device.pressCtrl` (RFC-0133).
        let ctrl = facts.modifiers & nexus_display_proto::surface_input::MOD_CTRL != 0;
        self.arm_drag(x, y, ctrl);
        self.pointer = Some((x, y));
        // The page's scroll layers at their offsets: the hit-test sees what the compositor shows.
        let (views, nv) = self.hit_views();
        // Interaction motion (RFC-0116): the press layer, and the dip the control's
        // category asks for, HELD until windowd's RELEASE. Resolved with the SAME
        // hit-test the dispatch below uses, BEFORE the re-emit (node ids are stable
        // across a paint-damage dispatch; the retain in `anim_sync` keeps the held
        // dip across a re-emit).
        let hit = self.view.hover_box_id_scrolled(
            &self.layout.boxes,
            "Tap",
            nexus_layout_types::FxPx::new(x),
            nexus_layout_types::FxPx::new(y),
            &views[..nv],
        );
        // A press into a text field is the FIELD's (TASK-0346 P2): it focuses and places the
        // caret (`announce_text_focus`, `press_text`) — never a Tap of a container or a modal's
        // backdrop below it. A control drawn over the field (a later box) still takes its own.
        let field = self.view.text_field_at(
            &self.layout.boxes,
            nexus_layout_types::FxPx::new(x),
            nexus_layout_types::FxPx::new(y),
            &views[..nv],
        );
        if field.is_some_and(|f| hit.is_none_or(|h| f >= h)) {
            // Traced as every quiet tap is: where it landed, never what the field holds.
            if self.trace_tap(x, y, field, None, None) {
                raw_marker("apphost: tap settled");
            }
            return TapOutcome::HandledQuietly;
        }
        // Some kinds animate a PART instead of the whole control (the toggle's
        // thumb): the handler carries a structural box-id offset (registry
        // `press_offset`, resolved at emit time — no widget kind leaks here).
        let press_part = hit.map(|h| {
            let off = self
                .view
                .handlers()
                .iter()
                .find(|(box_id, _)| *box_id == h)
                .map_or(0, |(_, e)| e.press_offset as usize);
            h + off
        });
        match (hit, press_part) {
            (Some(h), Some(p)) if p == h => self.interaction_press(h),
            // A slider's thumb grows at the press, wherever on the track it landed.
            (Some(h), Some(p)) if self.reads_track(h) => self.interaction_slider_thumb(h, p),
            (Some(_), _) => {} // part-press (toggle thumb) fires AFTER the flip below
            // No control here: a press still held (its release never came) lets go.
            _ => {
                self.interaction_release();
            }
        }
        // Inside a paged viewport the press may still become a drag of the track: the feedback
        // shows now, the Tap waits for the release (`probe/drag.rs`, TASK-0354 P12). So does the
        // Tap of a press whose chain holds a `LongPress` (RFC-0133): the press ends as one of
        // the two, or as a drag — a node without one keeps its Tap here, at the press.
        let long = self.long_press_at(x, y).is_some();
        if self.hold_tap((hit, press_part), long) {
            return TapOutcome::HandledQuietly;
        }
        let ctrl = self.drag.is_some_and(|d| d.held_ctrl());
        crate::pager_math::with_press_ctrl(ctrl, || self.tap_dispatch(x, y, hit, press_part))
    }

    /// The dispatch half of a tap at `(x, y)` on handler `hit` (its animated part `press_part`):
    /// the store moves, the dismiss reason, the pager verb, the damage, the trace, the motion
    /// sync — in this order. Run by `tap()` at the press, or at the release for a held tap (in a
    /// paged viewport, or under a `LongPress`), each inside `with_press_ctrl`.
    pub(super) fn tap_dispatch(
        &mut self,
        x: i32,
        y: i32,
        hit: Option<usize>,
        press_part: Option<usize>,
    ) -> TapOutcome {
        use nexus_dsl_runtime::Damage;
        let tokens = tokens_for(self.theme_mode);
        let device =
            device_for(self.shell_profile, self.w, &self.locale_tag, &self.keymap, self.theme_mode);
        let (views, nv) = self.hit_views();
        // The part's pre-dispatch x (the thumb slides on a toggle flip; the
        // slide-in animates from old − new).
        let part_x_before = press_part
            .and_then(|p| self.layout.boxes.iter().find(|b| b.node_id == p).map(|b| b.rect.x.0));
        let locale = super::app_locale!(self);
        let damage = match self.view.pointer_scrolled(
            tokens,
            &device,
            &locale,
            &mut self.host,
            &self.layout.boxes,
            "Tap",
            nexus_layout_types::FxPx::new(x),
            nexus_layout_types::FxPx::new(y),
            &views[..nv],
        ) {
            Ok(d) => d,
            Err(e) => {
                // A dispatch error must never be silent: the store may have
                // committed while the re-emit failed (stale UI). Bounded by
                // user tap rate.
                raw_marker(&alloc::format!("apphost: tap dispatch ERR {e:?}"));
                None
            }
        };
        // A tap on the open modal's backdrop fired its `on Dismiss` (TASK-0074
        // D3): name the reason for the ladder.
        self.note_dismiss();
        // Drain the in-process pager verb a dispatched effect may have parked
        // (`svc.shell.scrollToPage`, the dot tap) — the glide starts now and
        // the caller's `momentum_active()` frame-pulse arming keeps it ticking.
        if let Some(page) = self.host.pending_scroll_page.take() {
            self.pager_scroll_to(page);
        }
        if !matches!(damage, Some(Damage::Paint) | Some(Damage::Layout)) {
            // A handler DID run (an absorber like the panel's `PanelNoop`, or
            // one whose effect is off-surface such as a shell-profile switch) —
            // it just produced no repaint. That is not a miss, and reporting it
            // as one sends the next reader hunting a hit-test bug that is not
            // there.
            if hit.is_some() {
                // Traced like a repainting tap (bounded): a quiet tap is still
                // a tap that landed somewhere — the one position oracle the
                // live harness has. Nothing will present: settled at once.
                if self.trace_tap(x, y, hit, damage, None) {
                    raw_marker("apphost: tap settled");
                }
                return TapOutcome::HandledQuietly;
            }
            return TapOutcome::NoHandler;
        }
        // Pretext discipline: ONLY layout-class damage re-runs the engine
        // (widget props — including text content — record Layout deps).
        // A paint-only change re-renders from the RETAINED boxes — all of them: it names no
        // rectangle.
        let diff = matches!(damage, Some(Damage::Layout)).then(|| self.relayout_bounded());
        if diff.is_none() {
            self.pending.whole();
        }
        self.tap_present_owed = self.trace_tap(x, y, hit, damage, diff);
        // Part-press (toggle thumb): the flip has re-laid-out, the knob sits
        // at its new end — stretch it along the travel axis and slide it in
        // from where it was (node ids are stable across the re-emit).
        if let (Some(h), Some(p), Some(x0)) = (hit, press_part, part_x_before) {
            if p != h && !self.reads_track(h) {
                let x1 =
                    self.layout.boxes.iter().find(|b| b.node_id == p).map_or(x0, |b| b.rect.x.0);
                self.interaction_toggle_thumb(h, p, (x0 - x1) as f32);
            }
        }
        // The dispatch re-emitted the scene: reconcile the animation driver
        // with the new intents (a changed `.animate`/`.effect` value starts
        // its motion). The caller arms the frame pulse when `anim_active`.
        self.anim_sync();
        TapOutcome::Repainted
    }

    /// Re-lays out after a structural change and adds the rectangles it changed to the pending
    /// damage: a bounded change — an overlay toggles, a row swaps its value, a typed character
    /// — re-renders ONLY those instead of the whole frame (on the board a full-frame CPU raster
    /// costs most of a second; on the QEMU TCG boot it read as "menus never open"). Returns the
    /// change (a tap's trace says it); the structure is declared anew.
    pub(super) fn relayout_bounded(&mut self) -> crate::layout_diff::Changed {
        let Some((changed, _)) = self.relayout_diffed() else { return Default::default() };
        self.tree_dirty = true;
        changed
    }

    /// The relayout and its diff (`layout_diff`), with what the diff cannot see named beside it:
    /// an animated node paints at its transform — before the layout and after it — and a scroll
    /// layer an overlay came over or left shows in the base or in its band (`probe/damage.rs`).
    /// The previous retained state is taken, not cloned: the relayout rebuilds both lists, the
    /// old ones feed the diff, and the old boxes go to the caller. `None`: the layout failed and
    /// was abandoned — the screen still shows the retained boxes, they go back, nothing changed.
    pub(super) fn relayout_diffed(
        &mut self,
    ) -> Option<(crate::layout_diff::Changed, alloc::vec::Vec<nexus_layout::LayoutBox>)> {
        self.diffs = self.diffs.wrapping_add(1);
        self.hop_relayout(false);
        let (held, shown) = (self.held_spans(), self.base_shows());
        self.damage_animated();
        let old_boxes = core::mem::take(&mut self.layout.boxes);
        let old_texts = core::mem::take(&mut self.texts);
        if !self.relayout_retained() {
            self.layout.boxes = old_boxes;
            self.texts = old_texts;
            return None;
        }
        // What the motion layers hold changes their store rows, never the base's (P5).
        let changed = self.layout_change((&old_boxes, &old_texts), &held);
        self.damage_animated();
        self.damage_views(&shown, changed.shifted);
        self.hop_relayout(true);
        Some((changed, old_boxes))
    }

    /// Reserve `top` surface rows for the shell status bar and re-lay-out.
    ///
    /// The compositor owns the number (`OP_SURFACE_RECT`'s long-reserved `y`):
    /// it alone knows the bar height AND whether this window is maximized. A
    /// chromeless fullscreen window keeps its full-height surface — the glass
    /// still reaches y=0 and the translucent bar sits on it — while its
    /// content starts below. Floating windows get 0 and are placed below the
    /// bar instead.
    pub(super) fn apply_safe_area_top(&mut self, top: u32) {
        let px = nexus_layout_types::FxPx::new(top as i32);
        if !self.view.set_safe_area_top(px) {
            // A leaf page root has no content box to pad. Say so instead of
            // silently rendering under the bar.
            raw_marker("apphost: FAIL safe-area (page root is not a container)");
            return;
        }
        self.relayout_retained();
    }

    /// Pointer motion (`INPUT_KIND_MOVE`): re-resolve the hovered interactive box (same
    /// hit-test the Tap routing uses, over the scroll layers at their offsets). A change is
    /// MOTION — the wash layer moves (RFC-0109) — never a raster. Returns whether the hovered
    /// control changed.
    pub(super) fn hover(&mut self, x: i32, y: i32) -> bool {
        self.pointer = Some((x, y));
        let target = self
            .tap_target_at(x, y)
            // Container catch-alls (overlay backdrop, panel body) are TAP consumers, never hover
            // targets: the gate is the WASH's (short = a control) — a full-width list row washes —
            // and a container behind controls (the chrome's grab strip) takes none.
            .filter(|&id| crate::hover_wash::hover_washable(&self.layout.boxes, id))
            .filter(|&id| !self.holds_a_control(id));
        if target == self.hovered {
            return false;
        }
        self.hovered = target;
        // Interaction motion (RFC-0116): the new control's hover layer fades in, the old one's
        // out — opacity alone, never a size change; the caller arms the frame pulse.
        self.interaction_hover(target);
        true
    }

    /// The Tap handler under `(x, y)` — the scroll layers at their offsets: the hit-test every
    /// pointer path shares (tap, hover, a press the pointer leaves).
    pub(super) fn tap_target_at(&self, x: i32, y: i32) -> Option<usize> {
        let (views, nv) = self.hit_views();
        self.view.hover_box_id_scrolled(
            &self.layout.boxes,
            "Tap",
            nexus_layout_types::FxPx::new(x),
            nexus_layout_types::FxPx::new(y),
            &views[..nv],
        )
    }

    /// The content moved under a still pointer (a scroll step): what it hovers is resolved
    /// again — the wash follows the control now under the pointer.
    pub(super) fn rehover(&mut self) {
        if let Some((x, y)) = self.pointer {
            let _ = self.hover(x, y);
        }
    }

    /// Notes whether the pointer sits over a text field (the I-beam, RFC-0075): the field a tap
    /// there would focus (`View::text_field_at`), so hint and focusability can never disagree
    /// — a node that merely hears `Change` (a picture, a slider's cell) is no text field.
    pub(super) fn text_hover(&mut self, x: i32, y: i32) {
        let (views, nv) = self.hit_views();
        self.hover_text = self
            .view
            .text_field_at(
                &self.layout.boxes,
                nexus_layout_types::FxPx::new(x),
                nexus_layout_types::FxPx::new(y),
                &views[..nv],
            )
            .is_some();
    }

    /// Tells windowd the pointer shape this surface wants, when it changed: the closed hand
    /// while the held press moves something, the I-beam over a text field, else the default.
    pub(super) fn cursor_hint_sync(&mut self, client: &KernelClient, surface_id: u32) {
        use nexus_display_proto::surface_text as st;
        let want = match (self.grab, self.hover_text) {
            (true, _) => st::CURSOR_HINT_GRABBING,
            (false, true) => st::CURSOR_HINT_TEXT,
            (false, false) => st::CURSOR_HINT_DEFAULT,
        };
        if want != self.hint_sent {
            self.hint_sent = want;
            super::boot::send_cursor_hint(client, surface_id, want);
        }
    }

    /// Pointer left the surface (`INPUT_KIND_LEAVE`): the wash goes (motion). Returns whether a
    /// control was hovered.
    pub(super) fn hover_clear(&mut self) -> bool {
        self.pointer = None;
        let old = self.hovered.take();
        if old.is_some() {
            self.interaction_hover(None);
        }
        old.is_some()
    }

    /// Re-emits the scene under a NEW width class (mobile-first breakpoints:
    /// the resize crossed a `device.sizeClass` boundary, so `if device.*`
    /// arms select a different structure). Store state survives — this is a
    /// re-emit, never a remount. The caller runs `resize` (relayout) after.
    fn reemit_for_size_class(&mut self, new_w: u32) {
        let tokens = tokens_for(self.theme_mode);
        self.w = new_w;
        let device =
            device_for(self.shell_profile, new_w, &self.locale_tag, &self.keymap, self.theme_mode);
        let locale = super::app_locale!(self);
        if self.view.reemit(tokens, &device, &locale).is_err() {
            raw_marker("apphost: FAIL size-class reemit");
            return;
        }
        raw_marker("apphost: size-class reemit");
        // New structure ⇒ new node ids: reconcile animations + drop the
        // stale hover anchor, its layers, a held press (the next MOVE re-resolves).
        self.interaction_reset();
        self.anim_sync();
    }

    /// Publish this app's windowd surface id to the effect host — it rides
    /// in `CONTROL_WIN_*` values (window-kit app-menu window actions).
    pub(super) fn set_surface_id(&mut self, id: u32) {
        // A new surface: windowd holds no structure of it until the next is sent.
        self.sent_tree = nexus_display_proto::surface_layers::SurfaceTree::EMPTY;
        #[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
        {
            self.host.surface_id = id;
        }
        #[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
        let _ = id;
    }

    /// WM resize (`OP_SURFACE_RECT`): the current view at the new surface size — WITHOUT
    /// resetting store state (a remount would). Both width AND height take effect (the scene
    /// reflows to `w`; the render bound uses `h`). Mobile-first breakpoints: a width in another
    /// class (compact/regular/wide) changes the PAGE STRUCTURE (`if device.sizeClass` arms), and a
    /// plain relayout keeps the old arm — so the scene is emitted for the new class first.
    pub(super) fn resize(&mut self, w: u32, h: u32) {
        self.hop_relayout(false);
        if size_class_for(self.w) != size_class_for(w) {
            self.reemit_for_size_class(w);
        }
        self.w = w;
        self.h = h;
        self.row_scratch.resize(w as usize * 4, 0);
        // Box geometry moves under the pointer; the next MOVE re-resolves.
        self.interaction_reset();
        // ONE layout phase (TASK-0077C P2b): this used to repeat the layout
        // call and the text collection by hand — "relayout path does the
        // same", its own comment said — which left the resize frame outside
        // the generation arena and kept `texts` across frames with `clear()`.
        // The shared phase re-arms and re-clamps scroll extents as well.
        self.relayout_retained();
        self.hop_relayout(true);
    }
}
