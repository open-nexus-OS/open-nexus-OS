// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: windowd compositor runtime — per-frame input staging + routing.
//! Post-cleanup (cleanup-map): windowd owns ONLY hit-testing against the
//! z-stack (window_scene SSOT) and ROUTING to the target surface
//! (`OP_SURFACE_INPUT`); what a click DOES is the app's/widget's business.
//! The legacy chrome hit-paths (topbar/dropdown/sidebar/chat/search/settings/
//! avatar-greeter) are DELETED — that UI lives in the DSL shell/greeter apps.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: No tests (behavior covered via windowd QEMU smoke + host integration)

use super::*;
use nexus_display_proto::surface_motion::MotionBatch;

impl DisplayServerRuntime {
    /// STAGE one upstream input update into the frame-aligned sample instead of
    /// applying it now (`input_stage`): the latest cursor wins (we only render the
    /// newest position), wheel deltas SUM (no scroll notch is lost), and a button
    /// edge ends the batch — the staged press or release is applied here, at its own
    /// position, before the newer sample is staged. Replies can be sent immediately by
    /// the caller — staging always "accepts". This is the consumer half of the
    /// frame-aligned input model.
    pub(crate) fn stage_input_state(&mut self, state: VisibleState, motion: MotionBatch) -> u8 {
        if state.wheel_delta_y != 0 && self.wheel_stage_count < 40 {
            self.wheel_stage_count += 1;
            let _ = debug_println(&alloc::format!(
                "windowd: wheel staged n={} d={}",
                self.wheel_stage_count,
                state.wheel_delta_y
            ));
        }
        // RFC-0108 §hops (TASK-0355 P0): a batch is timed from its first sample.
        if self.input_stage.is_empty() {
            crate::compositor::frame_causes::input_staged(nexus_abi::nsec().unwrap_or(0));
        }
        if let Some((edge, edge_motion)) = self.input_stage.stage(state, &motion) {
            self.apply_input_state(edge, edge_motion);
        }
        STATUS_OK
    }

    /// Apply the frame's staged input sample ONCE (called from the present loop
    /// after draining the IPC batch). Returns true if there was input to apply.
    /// This collapses N raw events/frame into a single hit-test + hover + cursor
    /// move + scroll — the work is bounded by frame rate, not input rate.
    pub(crate) fn apply_staged_input(&mut self) -> bool {
        match self.input_stage.take() {
            Some((state, motion)) => {
                crate::compositor::frame_causes::input_applied(nexus_abi::nsec().unwrap_or(0));
                self.apply_input_state(state, motion);
                true
            }
            None => false,
        }
    }

    pub(crate) fn apply_input_state(&mut self, upstream: VisibleState, motion: MotionBatch) -> u8 {
        // RFC-0113 §2: the sample's pointer samples, for its MOVE or DRAG (`motion.rs`).
        self.motion.applied = motion;
        if !self.input_state_debug_emitted {
            let _ = debug_trace("dbg: windowd input state applied");
            // Input-chain hop I6: input reached windowd and was applied. The
            // present chain (gpud G1..G4) takes over from here to put it onscreen.
            let _ = debug_println("windowd: chain I6 input recv (state applied)");
            self.input_state_debug_emitted = true;
        }
        let old_state = self.state;
        let old_cursor_x = self.state.cursor_x;
        let old_cursor_y = self.state.cursor_y;
        self.state.virtio_raw_seen |= upstream.virtio_raw_seen;
        self.state.hid_normalized_seen |= upstream.hid_normalized_seen;
        self.state.pointer_route_live |= upstream.pointer_route_live;
        self.state.keyboard_route_live |= upstream.keyboard_route_live;
        self.state.input_visible_on |= upstream.input_visible_on
            || upstream.pointer_route_live
            || upstream.keyboard_route_live;
        self.state.cursor_move_visible |=
            upstream.cursor_move_visible || upstream.pointer_route_live;
        // ── windowd-owned hit-testing (compositor model) ──
        // inputd ships a raw display-space pointer + raw button/wheel/key facts;
        // windowd resolves routing against its own rendered geometry.
        let cursor_x = upstream.cursor_x;
        let cursor_y = upstream.cursor_y;
        // C1: the proof/target-test hover card is gone — nothing to hover-test.
        self.state.hover_visible = false;

        // Raw primary-button level from inputd; rising/falling edges are click/release.
        let primary_down = upstream.launcher_click_visible;
        let primary_press = primary_down && !old_state.launcher_click_visible;
        let primary_release = !primary_down && old_state.launcher_click_visible;
        self.state.launcher_click_visible = primary_down;

        let mut window_consumed_press = false;
        // TASK-0346 P2: the press's click count and modifiers ride its tap frame.
        if primary_press {
            let now = nexus_abi::nsec().unwrap_or(0);
            self.presses.press(now, cursor_x, cursor_y, upstream.modifiers);
        }
        // REMOVED: the bottom-left shell-switcher hotspot (ADR-0035's "current
        // dev trigger"). Its premise was "always wallpaper" — that stopped
        // being true when the desktop taskbar (56px) put a 36px launcher glyph
        // in exactly that corner. The hotspot ran FIRST and set
        // `window_consumed_press`, so ~20x18px of the launcher button silently
        // cycled the shell profile instead of opening the launcher.
        //
        // Nothing is lost: `CONTROL_SHELL_PROFILE` is the wired production path
        // (DSL `settings.set` → app-host → `set_shell_profile_wire`), and an
        // invisible UI affordance living in the compositor's input router is
        // the boundary violation this codebase explicitly forbids — windowd is
        // a compositor SERVICE; shell UI belongs to the shell.
        // RFC-0086: minimized windows live in the SHELL taskbar/dock now —
        // the compositor no longer draws or hit-tests a dock of its own; the
        // shell sends `OP_SURFACE_TASKBAR` to restore.
        // Windows, hit-tested FRONT-TO-BACK in the z/focus stack's order — the
        // exact reverse of the composite order (one SSOT in `window_scene`), so
        // input can never disagree with occlusion. The topmost window containing
        // the press consumes it; any press on a title bar or body raises +
        // focuses that window (click-to-raise).
        if primary_press && !window_consumed_press {
            use crate::compositor::shell_window::WindowPress;
            use crate::window_scene::WindowId;
            let (hit, hit_n) = self.windows.hit_order(self.capture.frozen());
            for i in 0..hit_n {
                let wid = hit[i];
                // Shell chrome contract: the strip above SHELL_TOPBAR_H, the
                // shell's panel glass and a shell modal belong to the SHELL —
                // they composite above every window (`shell_band`). Presses
                // there skip app windows and fall through to the desktop.
                if matches!(wid, WindowId::App(_)) && self.shell_owns_point(cursor_x, cursor_y) {
                    continue;
                }
                // A visible app window's frame; the desktop base is chromeless
                // full-screen. A slot WITHOUT a live surface (mid re-create /
                // failed re-open) must not consume presses — fall through.
                let (frame, app_idx) = match wid {
                    WindowId::App(a) => {
                        let idx = a as usize;
                        if self.apps[idx].surface_id.is_none() {
                            continue;
                        }
                        (self.apps[idx].win.frame(), Some(idx))
                    }
                    WindowId::Desktop => (
                        crate::compositor::shell_window::Frame {
                            x: 0,
                            y: 0,
                            w: self.mode.width,
                            h: self.mode.height,
                            title_h: 0,
                            close_w: 0,
                        },
                        None,
                    ),
                };
                // TASK-0074 D4: while a sibling window of the same owner is
                // app-modal, this window takes NO press — the press dies here
                // (it must not fall through to whatever lies beneath).
                if let Some(idx) = app_idx {
                    if let crate::modal_gate::Verdict::RefusedByModal { modal_idx } =
                        self.modal_verdict(idx)
                    {
                        let _ = debug_println(&crate::markers::press_refused_marker(
                            self.apps[modal_idx].surface_id.unwrap_or(0),
                        ));
                        window_consumed_press = true;
                        break;
                    }
                    if self.apps[idx].app_modal {
                        self.modal_proof.press();
                    }
                } else if self.desktop_modal {
                    self.modal_proof.press();
                }
                // Edge/corner grab RESIZES (floating windows only) — resolved
                // before the title/body press so the border band wins.
                if app_idx.is_some() && !self.windows.is_fullscreen(wid) {
                    if let Some(edge) = frame.resize_edge_at(cursor_x, cursor_y) {
                        window_consumed_press = true;
                        // The press trace below, for the edge: the injector reads it back.
                        let _ = debug_println(&alloc::format!(
                            "windowd: press app{} zone=edge at {cursor_x},{cursor_y}",
                            app_idx.unwrap_or(0)
                        ));
                        self.begin_window_resize(wid, edge, cursor_x, cursor_y);
                        break;
                    }
                }
                let press = frame.press(cursor_x, cursor_y);
                if let Some(idx) = app_idx {
                    if !matches!(press, WindowPress::Miss) {
                        // Fold-immune press trace (presses are rare): pins
                        // WHICH zone consumed a click on an app window — the
                        // "click did nothing and the window vanished" class
                        // is invisible without it.
                        let z = match press {
                            WindowPress::Close => "close",
                            WindowPress::Minimize => "min",
                            WindowPress::Maximize => "max",
                            WindowPress::TitleDrag => "drag",
                            WindowPress::Body => "body",
                            WindowPress::Miss => "miss",
                        };
                        let _ = nexus_abi::debug_write(
                            alloc::format!(
                                "windowd: press app{idx} zone={z} at {cursor_x},{cursor_y}\n"
                            )
                            .as_bytes(),
                        );
                    }
                }
                match press {
                    WindowPress::Close => {
                        window_consumed_press = true;
                        if let Some(idx) = app_idx {
                            // Track C3: fade-out first; close_app_window
                            // runs when the exit spring converges.
                            self.start_close_transition(idx);
                        }
                    }
                    WindowPress::Minimize => {
                        window_consumed_press = true;
                        // Track C3: fly-to-dock; minimize_window runs on
                        // convergence.
                        if let WindowId::App(i) = wid {
                            self.start_minimize_transition(i as usize);
                        }
                    }
                    WindowPress::Maximize => {
                        window_consumed_press = true;
                        // Track C3: grow/shrink between the two frames.
                        self.start_fullscreen_transition(wid);
                    }
                    WindowPress::TitleDrag => {
                        window_consumed_press = true;
                        self.raise_window(wid);
                        if let Some(idx) = app_idx {
                            // A tiled window comes off its tile at its pre-tile
                            // size, under the pointer (TASK-0066 Return).
                            self.untile_for_drag(idx, cursor_x);
                            self.apps[idx].win.begin_drag(cursor_x, cursor_y);
                        }
                    }
                    WindowPress::Body => {
                        window_consumed_press = true;
                        self.raise_window(wid);
                        // A body click on an app-client window is the APP's
                        // event (ADR-0042 R3): forward surface-local body
                        // coordinates; windowd keeps focus/raise only.
                        if let Some(idx) = app_idx {
                            if cursor_y >= frame.y {
                                let local_x = cursor_x - frame.x;
                                // The body starts at the frame's row 0 (TASK-0337: no
                                // compositor chrome).
                                let body_y = cursor_y - frame.y;
                                if body_y >= 0 {
                                    // RFC-0095: this window hears the drag the press may become.
                                    self.press_route = Some(input_hover::PressRoute::app(idx));
                                    let key = self.window_key(idx);
                                    crate::compositor::frame_causes::press_routed(key, now_ns());
                                    self.send_app_input(idx, local_x, body_y);
                                }
                            }
                        }
                        // A body press on the DESKTOP surface falls through to
                        // the desktop-input routing below (the desktop has no
                        // window chrome; the shell/greeter owns those pixels).
                        if wid == WindowId::Desktop {
                            window_consumed_press = false;
                        }
                    }
                    WindowPress::Miss => continue,
                }
                break;
            }
        }
        // Continue dragging whichever app window is mid-drag (ADR-0042, TASK-0336 P3): a
        // MOVE is the window's layer transform at gpud — fire-and-forget per pointer event,
        // composited at gpud's pace; the frame, the scene and every glass stay as they are
        // until the release (the planner keeps a moving window's blur). The old path
        // presented the scene at the new place per move and re-blurred the glass each time
        // — cycle 51's 12.8 passes a frame.
        for idx in 0..self.apps.len() {
            if !self.apps[idx].win.is_dragging() {
                continue;
            }
            // TASK-0066: the shell previews the zone a release here would take.
            self.push_tile_preview(idx, Some((cursor_x, cursor_y)));
            if self.drag_app_window(idx, cursor_x, cursor_y) && !self.drag_transform_marker {
                self.drag_transform_marker = true;
                let _ = debug_println("windowd: drag gpu-transform");
            }
        }
        // Continue an active edge-resize drag (TASK-0070 Phase 3).
        if self.resize_drag.is_some() {
            self.apply_window_resize(cursor_x, cursor_y);
        }
        if primary_release {
            // RFC-0095: the surface that took the press hears the release (the drag's end).
            self.release_press_route(cursor_x, cursor_y);
            // Drag-to-edge tiling (TASK-0066): releasing a TITLE drag with the
            // pointer at an edge or corner tiles the window (halves, quarters,
            // top = Fill).
            for idx in 0..self.apps.len() {
                if self.apps[idx].win.is_dragging() {
                    // The frame moves to where the drag showed it, then a tile may take it.
                    self.end_app_drag(idx, cursor_x, cursor_y);
                    let _ = self.apply_release_tile(idx, cursor_x, cursor_y);
                }
            }
            self.end_window_resize();
        }

        // Declarative desktop surface (Umbau #17 2c): a primary press that
        // NOTHING consumed — no window chrome/body — belongs to the DESKTOP
        // surface: the shell/greeter app-host owns those pixels. Forward
        // surface-local coordinates (the desktop is full-screen at the origin,
        // chromeless), same OP_SURFACE_INPUT path as app-window bodies.
        // windowd stays pure routing: what the click DOES is the shell's business.
        if primary_press
            && !window_consumed_press
            && self.windows.is_visible(crate::window_scene::WindowId::Desktop)
        {
            self.press_route = Some(input_hover::PressRoute::desktop());
            let desktop = super::surface_layers_encode::DESKTOP_OWNER;
            crate::compositor::frame_causes::press_routed(desktop, now_ns());
            self.send_desktop_input(cursor_x, cursor_y);
        }
        self.state.focus_visible |= upstream.focus_visible;
        // Reflect the momentary key-held state from inputd (which already sends
        // `keyboard_visible = keyboard_held`). Must NOT be OR-latched with
        // `keyboard_route_live` — that flag stays true forever once the keyboard
        // is seen, which would pin the "key pressed" highlight on permanently.
        // The once-only proof marker is latched separately in observer_state.
        self.state.keyboard_visible = upstream.keyboard_visible;
        self.state.wheel_up_visible = upstream.wheel_up_visible;
        self.state.wheel_down_visible = upstream.wheel_down_visible;
        self.state.cursor_x = upstream.cursor_x;
        self.state.cursor_y = upstream.cursor_y;
        // Pointer shape (TASK-0070 Phase 3): an active resize keeps its edge
        // shape; otherwise the topmost floating window's border band under the
        // cursor selects it; anything else restores the default pointer.
        self.update_cursor_shape_for_pointer(self.state.cursor_x, self.state.cursor_y);
        // Hover chain (RFC-0067 R2): forward the frame-aligned pointer sample
        // to the surface under it — the app-host hit-tests its interactive
        // boxes and blends the hover wash at PAINT time (no re-layout).
        // Bounded by frame rate (staged input), silent per move.
        let moved = old_cursor_x != self.state.cursor_x || old_cursor_y != self.state.cursor_y;
        if moved || !self.motion.applied.is_empty() {
            self.forward_pointer_hover(self.state.cursor_x, self.state.cursor_y);
        }
        // Wheel routing (Scroll-Track S1) — MUST run BEFORE the no-change
        // short-circuit below: the summed delta lives ONLY in the staged
        // frame (`upstream`), never in the mirrored `self.state`, so a pure
        // wheel series leaves `state == old_state` and the short-circuit
        // silently ate every notch after the indicator's first edge (the
        // "~10% of notches work" bug). Consumed exactly once per applied
        // frame; same hit-order SSOT as hover/taps.
        if upstream.wheel_delta_y != 0 {
            self.forward_wheel(self.state.cursor_x, self.state.cursor_y, upstream.wheel_delta_y);
        }
        // (A tiling chord or a capture key is no fact of a sample any more — TASK-0348 P17: it
        // is an event on the key channel, `key_input.rs`, applied once in order; the board's
        // cycles 73–81 lost every chord to this very short-circuit when it still rode here.)
        self.refresh_observer_state();
        if self.state == old_state {
            return STATUS_OK;
        }
        // ── Phase 0: Scene graph updates instead of damage rect queueing ──
        // Card active states: hover → slot 0, click → slot 1, keyboard → slot 2
        let hover_changed = old_state.hover_visible != self.state.hover_visible;
        let click_changed = old_state.launcher_click_visible != self.state.launcher_click_visible;
        let key_changed = old_state.keyboard_visible != self.state.keyboard_visible;
        if hover_changed {
            self.shell.set_card_active(0, self.state.hover_visible);
        }
        if click_changed {
            self.shell.set_card_active(1, self.state.launcher_click_visible);
        }
        if key_changed {
            self.shell.set_card_active(2, self.state.keyboard_visible);
        }
        // CPU repaint of the test cards whose state flags flipped — this is what
        // recolors the card borders (proof_box_border reads these flags).
        self.queue_target_damage(old_state, self.state);
        // Sidebar visibility
        if old_state.sidebar_open_visible != self.state.sidebar_open_visible {
            self.shell.set_sidebar_visible(self.state.sidebar_open_visible);
        }
        // Detect paint-only: only hover/click/keyboard flags changed, not cursor or text
        let cursor_changed =
            old_cursor_x != self.state.cursor_x || old_cursor_y != self.state.cursor_y;
        let paint_flags_changed = old_state.hover_visible != self.state.hover_visible
            || old_state.sidebar_open_visible != self.state.sidebar_open_visible
            || old_state.launcher_click_visible != self.state.launcher_click_visible
            || old_state.keyboard_visible != self.state.keyboard_visible;

        // Implicit transitions (RFC-0059 Phase 4): when paint flags change,
        // trigger spring animation for opacity/transform on the affected proof cards.
        if paint_flags_changed && !self.animation_driver.reduced_motion() {
            if !self.animation_proof.runtime_marker {
                let _ = debug_println(UIRUNTIME_ON);
                self.animation_proof.runtime_marker = true;
            }
            if !self.animation_proof.implicit_marker {
                let _ = debug_println(WINDOWD_IMPLICIT_TRANSITIONS_ON);
                self.animation_proof.implicit_marker = true;
            }
            let spring = animation::SpringConfig {
                stiffness: 200.0,
                damping: 20.0,
                mass: 1.0,
                initial_velocity: 0.0,
            };
            // Sidebar open/close uses a dedicated state so close actions are not
            // coupled to hover leave.
            if old_state.sidebar_open_visible != self.state.sidebar_open_visible {
                let sidebar_from =
                    if old_state.sidebar_open_visible { 0.0 } else { SIDEBAR_WIDTH as f32 };
                let sidebar_to =
                    if self.state.sidebar_open_visible { 0.0 } else { SIDEBAR_WIDTH as f32 };
                self.animation_driver.spring_to(
                    SIDEBAR_LAYER_ID,
                    AnimProp::TranslateX,
                    sidebar_from,
                    sidebar_to,
                    spring,
                );
                self.animation_driver.spring_to(
                    SIDEBAR_LAYER_ID,
                    AnimProp::Opacity,
                    self.animated_scene.sidebar_opacity,
                    if self.state.sidebar_open_visible { 1.0 } else { 0.0 },
                    spring,
                );
                if !self.animation_proof.timeline_marker {
                    let _ = debug_println(UIANIM_TIMELINE_ON);
                    self.animation_proof.timeline_marker = true;
                }
            }
            // The click and keyboard proof cards take no spring: no surface shows them where
            // the GPU composes, and every key press and release started one — ~0.4 s of frames
            // that change no pixel (cycle 61: 10–20 a second while typing, the keystroke's own
            // frame queued behind them; TASK-0335 P4).
        }
        if old_state.sidebar_open_visible != self.state.sidebar_open_visible {
            let _ = debug_println(if self.state.sidebar_open_visible {
                SIDEBAR_OPEN_MARKER
            } else {
                SIDEBAR_CLOSE_MARKER
            });
            // Sidebar is a GPU overlay — no CPU content in P1 changes on open/close.
            // Cache invalidation is deferred until the close animation completes.
            self.queue_gpu_blit_rect(self.sidebar_damage_rect());
        }
        self.paint_only_damage = paint_flags_changed && !cursor_changed;
        // Cursor hot path. Hardware overlay: the move is a 9-byte message to
        // gpud's cursor queue — the host repositions the overlay, no composite,
        // no blit, no present. The frame pipeline is not involved at all.
        // Software fallback: queue the merged old+new cursor rect — flush blits
        // that region from the retained Plane 1 and overlays BlendCursor.
        if self.hw_cursor_active {
            if cursor_changed {
                self.send_cursor_move_to_gpud();
            }
        } else if self.gl_cursor_active {
            // virgl procedural cursor: update gpud's pointer pos AND damage the
            // cursor rect so a present is scheduled — the build-up present
            // redraws the procedural arrow at the new spot (its VMO BlendCursor
            // is ignored while the GL build-up owns the scanout).
            if cursor_changed {
                self.send_cursor_move_to_gpud();
                self.queue_cursor_damage(
                    old_cursor_x,
                    old_cursor_y,
                    self.state.cursor_x,
                    self.state.cursor_y,
                );
            }
        } else {
            self.queue_cursor_damage(
                old_cursor_x,
                old_cursor_y,
                self.state.cursor_x,
                self.state.cursor_y,
            );
        }

        // Focus may have moved with this event (click-to-raise): keep imed's
        // window-focus relay current before the next key arrives (TASK-0074 D3).
        self.sync_surface_focus_to_imed();

        STATUS_OK
    }
}

/// The monotonic clock (ns) a routed press is stamped with.
fn now_ns() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}
