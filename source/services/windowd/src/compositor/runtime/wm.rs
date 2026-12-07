// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: windowd compositor runtime — window-management actions (TASK-0070
//! Phase 2): minimize, restore, fullscreen toggle, and the window
//! surface lifecycle. The DECISIONS live in the host-tested `window_scene`
//! stack; this module only applies them to the
//! runtime (surfaces, damage, markers). Post-cleanup (cleanup-map DELETE):
//! the only windows are the app-client (floating) and the desktop base — the
//! legacy chat/search/settings windows are DSL apps now.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: No tests (pure logic host-tested in `window_scene`)

use super::*;
use crate::compositor::shell_window::{Frame, ResizeEdge};
use crate::window_scene::WindowId;

/// Minimum resizable window size: the three title buttons + a label sliver
/// wide, the title bar + a few content rows tall.
pub(super) const MIN_WIN_W: u32 = 3 * 48 + 60;
pub(super) const MIN_WIN_H: u32 = 120;

impl DisplayServerRuntime {
    /// The window's current display-space frame. The desktop base is always
    /// the full display (its geometry follows the mode; never WM-changed).
    fn window_frame(&self, id: WindowId) -> Frame {
        match self.app_slot(id) {
            Some(slot) => slot.win.frame(),
            None => Frame {
                x: 0,
                y: 0,
                w: self.mode.width,
                h: self.mode.height,
                title_h: 0,
                close_w: 0,
            },
        }
    }

    /// Minimize a window. The SHELL taskbar/dock is the target (RFC-0086):
    /// the window stays open and reachable through its taskbar tile, which
    /// the window feed below keeps in sync — a window must NEVER become
    /// unreachable.
    pub(super) fn minimize_window(&mut self, id: WindowId) {
        if !self.windows.is_visible(id) || self.windows.is_minimized(id) {
            return;
        }
        let vacated = self.window_damage_rect(id);
        if let Some(slot) = self.app_slot_mut(id) {
            slot.win.end_drag();
        }
        self.windows.minimize(id);
        let _ = debug_println(&alloc::format!("windowd: minimize id={}", Self::window_name(id)));
        self.structure_changed(vacated, crate::damage_rects::Cause::Hidden);
        // Ghost guard: overlapping windows' destination-so-far blur caches may
        // hold the minimized window — re-blur them (see close_app_window).
        if let WindowId::App(i) = id {
            self.invalidate_overlapping_blur(vacated, i as usize);
        }
        // RFC-0086: the shell taskbar/dock IS the minimize target — it must
        // learn the new state or the window is unreachable from the UI.
        self.push_window_set();
    }

    /// Restore a minimized window (shell taskbar tile): composited again, raised,
    /// focused (blur cache invalidated — the backdrop may have changed).
    pub(super) fn restore_window(&mut self, id: WindowId) {
        if !self.windows.is_minimized(id) {
            return;
        }
        self.windows.restore(id);
        if let Some(slot) = self.app_slot_mut(id) {
            slot.win.blur_valid = false;
        }
        // The window's content is its app's buffer (RFC-0114): nothing to re-mount.
        let _ = debug_println(&alloc::format!("windowd: restore id={}", Self::window_name(id)));
        let rect = self.window_damage_rect(id);
        self.structure_changed(rect, crate::damage_rects::Cause::Shown);
        self.push_window_set();
        // Restoring a fullscreen window re-covers the chrome — full present.
        if self.windows.fullscreen_active().is_some() {
            self.full_frame_structure(crate::damage_rects::Cause::Shown);
        }
    }

    /// Toggle fullscreen on a window (the title-bar "□"). Fullscreen covers
    /// the chrome (`chrome_composited` gates on `fullscreen_active`); leaving
    /// restores the remembered floating origin.
    pub(super) fn toggle_fullscreen(&mut self, id: WindowId) {
        let WindowId::App(i) = id else {
            return; // the desktop base is never fullscreen-toggled
        };
        let idx = i as usize;
        let (mode_w, mode_h) = (self.mode.width, self.mode.height);
        if self.windows.is_fullscreen(id) {
            self.apps[idx].win.leave_fullscreen();
            self.windows.set_fullscreen(id, false);
            let _ = debug_println(&alloc::format!(
                "windowd: unfullscreen id={}",
                Self::window_name(id)
            ));
        } else {
            // Cover the display; the OP_SURFACE_RECT push below makes the app
            // re-create its surface at display size (its buffer is made at that
            // size then, RFC-0114). The client re-render owns the pixels.
            let _ = mode_h;
            let (fy, fh) = self.full_surface_frame(idx);
            self.apps[idx].win.enter_fullscreen(fy, mode_w, fh);
            self.windows.set_fullscreen(id, true);
            let _ =
                debug_println(&alloc::format!("windowd: fullscreen id={}", Self::window_name(id)));
        }
        // After the fullscreen flag settles (enter or leave), push the new
        // content rect so the app re-renders at the new size
        // (`push_app_content_rect` reads the flag → full display vs. inset).
        self.push_app_content_rect(idx);
        // Chrome visibility + window geometry both changed → full present.
        self.full_frame_structure(crate::damage_rects::Cause::Shown);
    }

    /// A whole-display STRUCTURE change (chrome appears or goes, fullscreen toggles, the
    /// desktop's surface is swapped): on the GPU path the present carries the layers and names
    /// no rectangle — the planner damages what came, went, moved or was reordered (RFC-0101 §8,
    /// a whole-screen rectangle made every glass blur again); on the CPU path the whole display.
    pub(super) fn full_frame_structure(&mut self, cause: crate::damage_rects::Cause) {
        let screen = DamageRect { x: 0, y: 0, width: self.mode.width, height: self.mode.height };
        self.structure_changed(screen, cause);
    }

    /// Whole-display damage (a theme change, a capture: content, not structure).
    pub(super) fn queue_full_frame_damage(&mut self) {
        self.queue_gpu_blit_rect(DamageRect {
            x: 0,
            y: 0,
            width: self.mode.width,
            height: self.mode.height,
        });
    }

    // ── Edge/corner resize + drag-to-edge snap (TASK-0070 Phase 3) ──

    /// Begin an edge-resize drag: remember the grabbed edge, the START frame
    /// (the math is deterministic in it) and the grab point.
    pub(super) fn begin_window_resize(&mut self, id: WindowId, edge: ResizeEdge, cx: i32, cy: i32) {
        let start = self.window_frame(id);
        self.raise_window(id);
        self.resize_drag = Some((id, edge, start, (cx, cy)));
        self.set_cursor_shape(cursor::CursorShape::for_edge(edge));
    }

    /// Continue an active edge-resize drag: recompute the frame from the drag
    /// START (no incremental drift), clamp to min size + display + the
    /// status-bar floor, apply.
    pub(super) fn apply_window_resize(&mut self, cx: i32, cy: i32) {
        let Some((id, edge, start, (gx, gy))) = self.resize_drag else {
            return;
        };
        let (min_y, (min_w, min_h)) = match id {
            WindowId::App(i) => (self.drag_bounds(i as usize).min_y, self.app_min_size(i as usize)),
            _ => (0, (MIN_WIN_W, MIN_WIN_H)),
        };
        let frame = Frame::resized(
            start,
            edge,
            cx - gx,
            cy - gy,
            min_w,
            min_h,
            self.mode.width,
            self.mode.height,
            min_y,
        );
        if frame != self.window_frame(id) {
            self.apply_window_frame(id, frame.x, frame.y, frame.w, frame.h);
        }
    }

    /// End an edge-resize drag (pointer release): one honest size marker.
    pub(super) fn end_window_resize(&mut self) {
        if let Some((id, _, _, _)) = self.resize_drag.take() {
            let frame = self.window_frame(id);
            let _ = debug_println(&alloc::format!(
                "windowd: resize id={} w={} h={}",
                Self::window_name(id),
                frame.w,
                frame.h
            ));
            // Resize negotiation: the client surface keeps its created size, so
            // on release tell the app its new CONTENT rect (window minus the
            // title bar). It re-creates its surface at that size, which
            // re-allocs the band on the fresh SURFACE_CREATE — the content grows
            // with the frame instead of only the shadow.
            if let WindowId::App(i) = id {
                self.push_app_content_rect(i as usize);
            }
        }
    }

    /// Apply an app-chrome window-mode request (`CONTROL_WIN_MODE`): the
    /// window-kit app menu's Split / Fullscreen / Free-form entries (AUTO =
    /// toggle fullscreen ⇄ freeform, the zoom semantics). Updates the slot's
    /// INTENT mode (the presentation resolver + re-creates follow it), frames
    /// the window per the shell-chrome work-area rules, and pushes the new
    /// content rect so the client re-creates its surface at that size.
    pub(super) fn apply_window_mode(&mut self, idx: usize, value: u8) {
        use nexus_display_proto::client_surface as wire;
        let wid = WindowId::App(idx as u16);
        let full_now = self.windows.is_fullscreen(wid)
            || self.apps[idx].wm_mode.unwrap_or(self.apps[idx].intent_mode)
                == wire::WIN_MODE_FULLSCREEN;
        let mode = match value {
            wire::WIN_MODE_AUTO => {
                if full_now {
                    wire::WIN_MODE_FREEFORM
                } else {
                    wire::WIN_MODE_FULLSCREEN
                }
            }
            other => other,
        };
        match mode {
            wire::WIN_MODE_FULLSCREEN => {
                self.apps[idx].wm_mode = Some(wire::WIN_MODE_FULLSCREEN);
                if !self.windows.is_fullscreen(wid) {
                    // Reuses the WM toggle: work-area frame, band residency,
                    // content-rect push, full damage.
                    self.toggle_fullscreen(wid);
                } else {
                    self.push_app_content_rect(idx);
                }
                let _ = debug_println("windowd: win mode fullscreen");
            }
            wire::WIN_MODE_SPLIT => {
                // Presentation-only: the INTENT becomes freeform (a split
                // window is a positioned floating window); the frame snaps
                // to the left work-area half.
                self.apps[idx].wm_mode = Some(wire::WIN_MODE_FREEFORM);
                if self.windows.is_fullscreen(wid) {
                    self.toggle_fullscreen(wid);
                }
                // The legacy "split" mode IS the left-half tile (TASK-0066): one
                // geometry path, the feed learns the zone, Return knows the way back.
                self.apply_zone(idx, crate::zones::Zone::LeftHalf);
                let _ = debug_println("windowd: win mode split");
            }
            _ => {
                // Free form: centred in the work area BELOW the status bar.
                // A floating window never runs under the bar — only a
                // chromeless FULLSCREEN one does, and it insets its content
                // instead (`surface_presentation::bar_geometry`).
                self.apps[idx].wm_mode = Some(wire::WIN_MODE_FREEFORM);
                if self.windows.is_fullscreen(wid) {
                    self.toggle_fullscreen(wid);
                }
                let top = self.full_surface_frame(idx).0;
                let wa_h = self.work_area_h().saturating_sub(top as u32);
                // ¾ wide, ⅚ tall — MUST stay the fraction `handle_surface_intent`
                // answers, or a freeform flip re-creates at a different size
                // than the window mounted with (design proportion: the
                // handoffs' 900×600 windows; ¾ height could not seat a
                // sidebar's full section list).
                let w = (self.mode.width * 3 / 4).max(MIN_WIN_W);
                let h = (wa_h * 5 / 6).max(MIN_WIN_H);
                let x = ((self.mode.width.saturating_sub(w)) / 2) as i32;
                let y = top + ((wa_h.saturating_sub(h)) / 2) as i32;
                self.apply_window_frame(wid, x, y, w, h);
                self.push_app_content_rect(idx);
                let _ = debug_println("windowd: win mode freeform");
            }
        }
        self.queue_full_frame_damage();
    }

    /// The window's minimum content size: the app's (RFC-0117) and the WM's, within the work area.
    pub(super) fn app_min_size(&self, idx: usize) -> (u32, u32) {
        let work = (self.mode.width, self.work_area_h());
        crate::window_size::minimum(self.apps[idx].intent_min, (MIN_WIN_W, MIN_WIN_H), work)
    }

    /// Tell the app-client its current CONTENT rect (`OP_SURFACE_RECT`) so it
    /// re-creates its surface at that size (WM owns geometry).
    pub(crate) fn push_app_content_rect(&mut self, idx: usize) {
        // The content IS the frame (TASK-0337): the app draws its chrome inside it.
        let cw = self.apps[idx].win.w.min(u32::from(u16::MAX)) as u16;
        let ch = self.apps[idx].win.h.min(u32::from(u16::MAX)) as u16;
        // The status-bar rows this surface keeps clear, in the `y` the wire has
        // always reserved and always sent as 0 (see `content_top_inset`).
        let inset = self.content_top_inset(idx).min(u32::from(u16::MAX)) as u16;
        let rect = nexus_display_proto::client_surface::encode_surface_rect(0, inset, cw, ch);
        let _ = self.send_app_frame(idx, &rect);
    }

    /// Apply a display-space frame to a window: damage the vacated region,
    /// resize, re-render, damage the new region. The SINGLE geometry-apply
    /// path shared by edge resize, snap halves, and the fullscreen toggle.
    pub(super) fn apply_window_frame(&mut self, id: WindowId, x: i32, y: i32, w: u32, h: u32) {
        let WindowId::App(i) = id else {
            // The desktop base is always the full display — never repositioned
            // or resized by the WM (its geometry follows the mode, pushed to
            // the shell app-host as the full content rect).
            return;
        };
        let idx = i as usize;
        let old = self.window_damage_rect(id);
        self.structure_changed(old, crate::damage_rects::Cause::MovedRegion);
        // Resize negotiation: let the frame grow to the requested size in BOTH
        // axes (mode-bounded). The glass composite samples at most the content
        // (`glass_params`), so growing past it never over-reads; on release
        // `end_window_resize` pushes this size and the app re-creates its surface.
        // Never below the app's minimum (RFC-0117): a tile zone or a restore smaller than it
        // gives the window its minimum on that axis.
        let (min_w, min_h) = self.app_min_size(idx);
        let w = w.max(min_w).min(self.mode.width);
        let h = h.max(min_h).min(self.mode.height);
        self.apps[idx].win.set_frame(x, y, w, h);
        let new = self.window_damage_rect(id);
        self.structure_changed(new, crate::damage_rects::Cause::MovedRegion);
    }

    /// Select the pointer shape for the current pointer position: an ACTIVE
    /// resize drag pins its edge shape; otherwise the topmost floating
    /// window's border band under the cursor picks one; else default.
    pub(super) fn update_cursor_shape_for_pointer(&mut self, cx: i32, cy: i32) {
        let shape = if let Some((_, edge, _, _)) = self.resize_drag {
            cursor::CursorShape::for_edge(edge)
        } else if self.press_cursor_hint()
            == nexus_display_proto::surface_text::CURSOR_HINT_GRABBING
        {
            // The surface that holds the press moves something under it: the hand stays
            // wherever the pointer goes, and goes with the release.
            cursor::CursorShape::Grabbing
        } else {
            let (hit, n) = self.windows.hit_order(self.capture.frozen());
            let mut shape = cursor::CursorShape::Default;
            let mut over_window = false;
            for &wid in &hit[..n] {
                // Only floating app windows have resizable borders; the
                // desktop base fills the display and never shows a resize
                // cursor (it would read as a broken affordance on the shell
                // and the greeter).
                let Some(slot) = self.app_slot(wid) else {
                    continue;
                };
                let hint = slot.cursor_hint;
                let frame = self.window_frame(wid);
                if frame.contains(cx, cy) {
                    over_window = true;
                    if !self.windows.is_fullscreen(wid) {
                        if let Some(edge) = frame.resize_edge_at(cx, cy) {
                            shape = cursor::CursorShape::for_edge(edge);
                            break;
                        }
                    }
                    // Body (no resize edge): the app's cursor hint decides
                    // (I-beam over editable fields, RFC-0075).
                    if hint == nexus_display_proto::surface_text::CURSOR_HINT_TEXT {
                        shape = cursor::CursorShape::Text;
                    }
                    break; // topmost window under the pointer decides
                }
            }
            // Pointer over the desktop base (greeter/shell fields).
            if !over_window
                && self.desktop_cursor_hint == nexus_display_proto::surface_text::CURSOR_HINT_TEXT
            {
                shape = cursor::CursorShape::Text;
            }
            shape
        };
        self.set_cursor_shape(shape);
    }
}

impl DisplayServerRuntime {
    /// A window's band was reordered (`WindowStack::raise`): a structure change (RFC-0101 §8).
    /// Where the GPU composes the present carries the new order and the planner redraws the
    /// overlap — no rect is named; the CPU path blits every window again, as before. The GPU path
    /// once queued all windows as one key-0 box and every glass in it blurred again (TASK-0355 P2).
    pub(super) fn raised_damage(&mut self) {
        if self.gpu_composes {
            self.owe_frame();
            return;
        }
        let (order, n) = self.windows.order(self.capture.frozen());
        for &wid in &order[..n] {
            let rect = self.window_damage_rect(wid);
            self.queue_gpu_blit_rect(rect);
        }
    }
}
