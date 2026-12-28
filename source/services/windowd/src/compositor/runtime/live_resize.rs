// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: windowd compositor runtime — a window's size and its app (ADR-0119). The frame
//! follows the pointer at once; the app is asked for the size of the frame, one ask at a time
//! ([`DisplayServerRuntime::want_content_rect`], the one way any change of a window's geometry
//! reaches its app), and answers in place (`OP_SURFACE_RESIZE`, staged until its present) or with
//! a new surface. Until it does its picture stands one to one on the window's own colour. The
//! rules are pure and host-tested: `crate::resize_talk` (what to ask, the room of a dragged
//! window's buffer), `crate::resize_frame` (what is drawn), `crate::client_surface` (the staged
//! geometry); this file applies them. windowd never waits on the app and counts no time.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the rules on the host; the lanes' `windowd: live resize id=` (a drag) and
//!   `windowd: window sized id=` (a tile, a maximize, a return)
//! ADR: docs/adr/0119-a-window-is-resized-by-a-conversation-the-frame-follows-the-pointer-the-app-answers-the-latest-size.md

use super::surface_buffers::Owner;
use super::*;
use crate::client_surface::{ClientSurface, Committed, Delivery};
use crate::compositor::shell_window::{Frame, ResizeEdge};
use crate::resize_talk::{self, Answer, Ask, Drag, Step, Window};
use crate::window_scene::WindowId;
use nexus_display_proto::client_surface as wire;

/// What an edge drag began with: the edge, the frame it had (the math is deterministic in it),
/// the grab point.
pub(super) type EdgeGrab = (ResizeEdge, Frame, (i32, i32));

impl DisplayServerRuntime {
    /// Begin an edge-resize drag of a floating window: remember the grabbed edge, the START frame
    /// and the grab point. The window stands on its own colour until the drag is over.
    pub(super) fn begin_window_resize(&mut self, id: WindowId, edge: ResizeEdge, cx: i32, cy: i32) {
        // The desktop's geometry is the display's.
        let WindowId::App(i) = id else { return };
        let slot = usize::from(i);
        let start = self.apps[slot].win.frame();
        self.raise_window(id);
        self.resize_drag = Some(Drag { slot, grab: (edge, start, (cx, cy)) });
        self.apps[slot].talk.drag_begins();
        self.settle_underlay(slot);
        self.set_cursor_shape(cursor::CursorShape::for_edge(edge));
    }

    /// Continue an active edge-resize drag: recompute the frame from the drag START (no
    /// incremental drift), clamp to min size + display + the status-bar floor, apply — and tell
    /// the app, when it has answered the size before.
    pub(super) fn apply_window_resize(&mut self, cx: i32, cy: i32) {
        let Some(Drag { slot, grab: (edge, start, (gx, gy)) }) = self.resize_drag else {
            return;
        };
        let min_y = self.drag_bounds(slot).min_y;
        let (min_w, min_h) = self.app_min_size(slot);
        let (mode_w, mode_h) = (self.mode.width, self.mode.height);
        let f = Frame::resized(start, edge, cx - gx, cy - gy, min_w, min_h, mode_w, mode_h, min_y);
        if f != self.apps[slot].win.frame() {
            self.apply_window_frame(WindowId::App(slot as u16), f.x, f.y, f.w, f.h);
            self.apps[slot].talk.drag_step();
            self.want_content_rect(slot);
        }
    }

    /// End an edge-resize drag (pointer release): one honest size marker, what the drag came to,
    /// and the app is to have the final size.
    pub(super) fn end_window_resize(&mut self) {
        let Some(Drag { slot, .. }) = self.resize_drag.take() else { return };
        let name = Self::window_name(WindowId::App(slot as u16));
        let frame = self.apps[slot].win.frame();
        let _ =
            debug_println(&alloc::format!("windowd: resize id={name} w={} h={}", frame.w, frame.h));
        let n = self.apps[slot].talk.drag_ends();
        let _ = debug_println(&alloc::format!(
            "windowd: live resize id={name} steps={} answers={} in_place={} remade={}",
            n.steps,
            n.answers(),
            n.in_place,
            n.remade
        ));
        self.want_content_rect(slot);
    }

    fn is_edge_dragged(&self, slot: usize) -> bool {
        self.resize_drag.is_some_and(|d| d.slot == slot)
    }

    /// Slot `slot` is given up: its conversation ends, and so does a drag that names it (the
    /// slot's next window would follow the pointer).
    pub(super) fn end_resize_of(&mut self, slot: usize) {
        self.apps[slot].talk.reset();
        if resize_talk::end_drag_of(&mut self.resize_drag, slot) {
            self.update_cursor_shape_for_pointer(self.state.cursor_x, self.state.cursor_y);
        }
    }

    /// The app in slot `idx` is to have its window's size and inset: asked now
    /// (`OP_SURFACE_RECT`), or when it has answered what it was asked before — then with the size
    /// the window has by that time. The ONE way a window asks its app for a size, called by every
    /// change of its geometry, its inset or its being shown — and the window stands on what its
    /// frame and its app's picture are now.
    pub(crate) fn want_content_rect(&mut self, idx: usize) {
        let wid = WindowId::App(idx as u16);
        // The surface the app draws into: one it created and has not presented yet is no answer
        // and gets no question.
        let a = &self.apps[idx];
        let surface = a.surface_id.and_then(|id| self.client_surfaces.get_by_id(id));
        let surface = surface.filter(|s| s.last_seq != 0);
        // The content IS the frame (TASK-0337): the app draws its chrome inside it.
        let window = Window {
            shown: self.windows.is_visible(wid) && !self.windows.is_minimized(wid),
            dragged: self.is_edge_dragged(idx),
            frame: (a.win.w, a.win.h),
            inset: self.content_top_inset(idx),
            surface: surface.map(|s| (s.width, s.height, s.rows)),
            buffer: surface.and_then(|s| s.buffer).map(|b| (b.width, b.rows)),
        };
        if let Step::Send(ask) = self.apps[idx].talk.wants(&window) {
            if !self.send_app_frame(idx, &encode(ask)) {
                self.apps[idx].talk.unsent();
            }
        }
        self.settle_underlay(idx);
    }

    /// The desktop's app is to have the display's size: the same conversation. Asked for a
    /// surface that has not presented too: a shell that created too small makes it anew before
    /// its first frame shows.
    pub(super) fn want_desktop_rect(&mut self) {
        // Until its channel is bound the channel here is another client's.
        if self.desktop_pending_nonce.is_some() {
            return;
        }
        let Some(channel) = self.desktop_channel else { return };
        let surface = self.desktop_surface_id.and_then(|id| self.client_surfaces.get_by_id(id));
        let surface = surface.map(|s| (s.width, s.height));
        let px = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
        let ask = Ask { w: px(self.mode.width), h: px(self.mode.height), inset: 0, flags: 0 };
        if let Step::Send(ask) = self.desktop_talk.want(ask, surface) {
            if !self.client_send(channel, &encode(ask), Delivery::Intent).accepted() {
                self.desktop_talk.unsent();
            }
        }
    }

    /// `owner`'s app presented into `surface`. A present that committed another geometry, or a
    /// surface's first, is the answer to what was asked: the window stands on what it is now,
    /// and the app is asked for the size the window has meanwhile.
    pub(super) fn note_answer(&mut self, owner: Owner, surface: &ClientSurface) {
        let how = match surface.committed {
            Committed::WithTree | Committed::Bare => Answer::InPlace,
            Committed::Nothing if surface.last_seq == 1 => Answer::Remade,
            Committed::Nothing => {
                // No answer, but the app reads its events again: an ask its outbox refused.
                if let Owner::App(idx) = owner {
                    if self.apps[idx].talk.waits() {
                        self.want_content_rect(idx);
                    }
                }
                return;
            }
        };
        match owner {
            Owner::Desktop => {
                if self.desktop_talk.answered(how) {
                    self.want_desktop_rect();
                }
            }
            Owner::App(idx) => {
                // Or the window manager gave the window another frame than its app created for (a
                // minimum, the work area): once per size, or its picture would stay cut.
                let win = &self.apps[idx].win;
                let differs = (win.w, win.h) != (surface.width.into(), surface.height.into());
                // A drag says at its end what it came to; every other size says it is there.
                if self.apps[idx].talk.open() && !self.is_edge_dragged(idx) {
                    let _ = debug_println(&alloc::format!(
                        "windowd: window sized id={} w={} h={} how={}",
                        Self::window_name(WindowId::App(idx as u16)),
                        surface.width,
                        surface.height,
                        if matches!(how, Answer::InPlace) { "in-place" } else { "remade" },
                    ));
                }
                if self.apps[idx].talk.answered(how) || differs {
                    self.want_content_rect(idx);
                } else {
                    self.settle_underlay(idx);
                }
            }
        }
    }

    /// The buffer to ask gpud for, for slot `idx`'s create of `(width, height, rows)`: with room
    /// for every frame the pointer can still give it while its edge is dragged.
    pub(super) fn buffer_size_for(&mut self, idx: usize, create: (u16, u16, u16)) -> (u16, u16) {
        let reach = self.is_edge_dragged(idx).then(|| {
            let top = self.drag_bounds(idx).min_y.max(0) as u32;
            (self.mode.width, self.mode.height.saturating_sub(top))
        });
        self.apps[idx].talk.buffer_size(create, reach)
    }

    /// Whether slot `idx`'s frame is the window manager's word over a create that arrives now:
    /// its edge is dragged, or a size was asked for or waits to be.
    pub(super) fn keeps_frame(&self, idx: usize) -> bool {
        self.is_edge_dragged(idx) || self.apps[idx].talk.open()
    }

    /// Slot `idx` stands on its underlay, or no longer (`resize_frame::stands_on_underlay`). A
    /// window that starts or closes is its patch alone, and keeps it.
    pub(super) fn settle_underlay(&mut self, idx: usize) {
        if self.apps[idx].is_patch_alone() {
            return;
        }
        let win = &self.apps[idx].win;
        let base = self.shown_surface(Owner::App(idx));
        let base = base.and_then(|id| self.client_surfaces.get_by_id(id));
        let base = base.map(|s| (u32::from(s.width), u32::from(s.height)));
        let dragged = self.is_edge_dragged(idx);
        if crate::resize_frame::stands_on_underlay(dragged, (win.w, win.h), base) {
            // Without room in the atlas the window has the shape of its picture until the answer.
            let _ = self.apps[idx].solid.is_some() || self.show_solid(idx);
        } else if self.apps[idx].solid.is_some() {
            self.drop_solid(idx);
            let rect = self.app_window_damage_rect(idx);
            self.structure_changed(rect, Cause::Solid);
        }
    }

    /// `OP_SURFACE_RESIZE` from `sender_sid`: the surface's next geometry, staged for its next
    /// present (RFC-0114 §3). Taken: no answer. `Some((refusal, sent))`: refused, with nothing
    /// changed; `sent`: it went out on the sender's own channel — never on another client's.
    pub(crate) fn handle_surface_resize(
        &mut self,
        frame: &[u8],
        sender_sid: u64,
    ) -> Option<([u8; wire::SURFACE_ACK_FRAME_LEN], bool)> {
        let (id, taken) = match wire::decode_surface_resize(frame) {
            None => (0, Err(wire::SURFACE_STATUS_MALFORMED)),
            Some(r) => {
                let owner = self.surface_owner_sid(r.surface_id);
                let geometry = (r.width, r.height, r.rows, r.store_w);
                let taken = self.client_surfaces.resize(r.surface_id, owner, sender_sid, geometry);
                (r.surface_id, taken)
            }
        };
        let status = taken.err()?;
        if self.app_present_reject_markers < 8 {
            self.app_present_reject_markers += 1;
            let _ = debug_println(&alloc::format!(
                "WINDOWD: surface resize refused id={id} status={status} sender={sender_sid:#x}"
            ));
        }
        let ack = wire::encode_surface_ack(wire::OP_SURFACE_RESIZE, status, id);
        let sent = self
            .channel_of_sender(id, sender_sid)
            .is_some_and(|ch| self.client_send(ch, &ack, Delivery::Ack).accepted());
        Some((ack, sent))
    }

    /// A channel of the client `sender_sid`: its window's that holds surface `id`, else any of
    /// its own. The desktop's only when it owns the desktop and is bound (a greeter whose surface
    /// a shell replaced has none any more).
    fn channel_of_sender(&self, id: u32, sender_sid: u64) -> Option<u32> {
        let own = |sid: u64| crate::layer_geometry::owns(sid, sender_sid);
        let windows = || self.apps.iter().filter(|a| own(a.owner_sid));
        let named = windows().find(|a| a.surface_id == Some(id) || a.retiring == Some(id));
        let desktop = own(self.desktop_owner_sid) && self.desktop_pending_nonce.is_none();
        named
            .and_then(|a| a.event_channel)
            .or_else(|| windows().find_map(|a| a.event_channel))
            .or_else(|| self.desktop_channel.filter(|_| desktop))
    }
}

fn encode(ask: Ask) -> [u8; wire::SURFACE_RECT_FRAME_LEN] {
    wire::encode_surface_rect(ask.flags, ask.inset, ask.w, ask.h)
}
