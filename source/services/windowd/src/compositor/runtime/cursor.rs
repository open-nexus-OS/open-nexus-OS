// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: windowd compositor runtime — cursor upload + HW-overlay move + SW damage.
//! OWNERS: @ui
//! STATUS: Experimental
//!
//! Split out of `runtime/mod.rs` (TASK-0063 modularization): the
//! `DisplayServerRuntime` methods for the pointer. `upload_cursor_bitmap_to_gpud`
//! arms the cursor (HW overlay on the cursor virtqueue, else software BlendCursor);
//! `send_cursor_move_to_gpud` is the reactive HW hot path (fire-and-forget, no
//! present). `merged_cursor_damage_rect`/`queue_cursor_damage` are the software
//! fallback's old∪new cursor-rect damage. Child module of `runtime`, so it reads
//! the runtime's private state; `pub(super)` so the parent + siblings call it.

use super::*;
use crate::cursor_assets::CursorSet;

/// First shape-cache slot of the loading-ring frames (after the 7 pointer
/// shapes); `cursor_assets::RING_FRAMES` consecutive slots follow. Fits
/// `nexus_display_proto::CURSOR_SHAPE_SLOTS` (16).
const RING_SLOT_BASE: u8 = CursorShape::ALL.len() as u8;
const _: () = assert!(
    RING_SLOT_BASE as usize + crate::cursor_assets::RING_FRAMES
        <= nexus_display_proto::CURSOR_SHAPE_SLOTS
);
/// Replies kept while the first cursor upload waits for its answer (a present's ack or a
/// control ack each); past this bound the drain handles the answer later.
const UPLOAD_EARLY_REPLIES: usize = 16;
/// Ring rotation step (~90ms → 8 frames ≈ 0.72s per revolution).
const CURSOR_RING_STEP_NS: u64 = 90_000_000;
/// The ring's sprites per turn.
const RING_FRAMES: u8 = crate::cursor_assets::RING_FRAMES as u8;
/// Wait-ring failsafe: give up on a launch that never surfaces.
const CURSOR_WAIT_TIMEOUT_NS: u64 = 4_000_000_000;

/// The pointer shapes windowd can arm (TASK-0070 Phase 3). One sprite per
/// shape, all 32×32 — a shape switch is a plain `OP_UPLOAD_CURSOR` re-send
/// (4 KB < the 8 KB IPC frame cap), so no new wire op exists for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CursorShape {
    Default,
    ResizeEw,
    ResizeNs,
    ResizeNesw,
    ResizeNwse,
    /// Text I-beam (app cursor-hint over editable fields, RFC-0075).
    Text,
    /// The closed hand (app cursor-hint while its held press moves something).
    Grabbing,
}

impl CursorShape {
    /// Sprite bytes + dimensions + hotspot for this shape in `set` (the theme's variant).
    pub(super) fn sprite(self, set: &CursorSet) -> (&'static [u8], u32, u32, i32, i32) {
        let (dim, hot) = (crate::cursor_assets::DIM, crate::cursor_assets::CENTER_HOT);
        let (arrow_x, arrow_y) = crate::cursor_assets::ARROW_HOT;
        match self {
            CursorShape::Default => (set.arrow, dim, dim, arrow_x, arrow_y),
            CursorShape::ResizeEw => (set.resize_ew, dim, dim, hot, hot),
            CursorShape::ResizeNs => (set.resize_ns, dim, dim, hot, hot),
            CursorShape::ResizeNesw => (set.resize_nesw, dim, dim, hot, hot),
            CursorShape::ResizeNwse => (set.resize_nwse, dim, dim, hot, hot),
            CursorShape::Text => (set.text, dim, dim, hot, hot),
            CursorShape::Grabbing => {
                let (hand_x, hand_y) = crate::cursor_assets::HAND_HOT;
                (set.grabbing, dim, dim, hand_x, hand_y)
            }
        }
    }

    /// All shapes, in shape-cache slot order (`id` = index).
    pub(crate) const ALL: [CursorShape; 7] = [
        CursorShape::Default,
        CursorShape::ResizeEw,
        CursorShape::ResizeNs,
        CursorShape::ResizeNesw,
        CursorShape::ResizeNwse,
        CursorShape::Text,
        CursorShape::Grabbing,
    ];

    /// Stable shape-cache slot id (gpud side: OP_UPLOAD/SELECT_CURSOR_SHAPE).
    pub(crate) fn id(self) -> u8 {
        match self {
            CursorShape::Default => 0,
            CursorShape::ResizeEw => 1,
            CursorShape::ResizeNs => 2,
            CursorShape::ResizeNesw => 3,
            CursorShape::ResizeNwse => 4,
            CursorShape::Text => 5,
            CursorShape::Grabbing => 6,
        }
    }

    /// Marker-stable shape name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            CursorShape::Default => "default",
            CursorShape::ResizeEw => "ew-resize",
            CursorShape::ResizeNs => "ns-resize",
            CursorShape::ResizeNesw => "nesw-resize",
            CursorShape::ResizeNwse => "nwse-resize",
            CursorShape::Text => "text",
            CursorShape::Grabbing => "grabbing",
        }
    }

    /// The shape for a resize edge grab/hover.
    pub(crate) fn for_edge(edge: crate::compositor::shell_window::ResizeEdge) -> Self {
        use crate::compositor::shell_window::ResizeEdge as E;
        match edge {
            E::Left | E::Right => CursorShape::ResizeEw,
            E::Top | E::Bottom => CursorShape::ResizeNs,
            E::TopRight | E::BottomLeft => CursorShape::ResizeNesw,
            E::TopLeft | E::BottomRight => CursorShape::ResizeNwse,
        }
    }
}

impl DisplayServerRuntime {
    /// Switch the pointer shape (edge hover / active resize). Hot path: a
    /// 2-byte fire-and-forget OP_SELECT_CURSOR_SHAPE against gpud's pre-filled
    /// shape cache — no blocking round-trip per window-edge crossing. Falls
    /// back to the full blocking upload while the cache isn't pushed (or a
    /// send fails), so a lost cache can never lose the pointer. Rate: only on
    /// actual change.
    pub(crate) fn set_cursor_shape(&mut self, shape: CursorShape) {
        if shape == self.cursor_shape {
            return;
        }
        self.cursor_shape = shape;
        let (_, w, h, hot_x, hot_y) = shape.sprite(self.cursor_set());
        self.cursor_hot = (hot_x, hot_y);
        self.cursor_width = w;
        self.cursor_height = h;
        let _ = debug_println(&alloc::format!("cursor: shape={}", shape.name()));
        let selected = self.shape_cache_pushed && {
            let frame = [GPU_SELECT_CURSOR_SHAPE_OP, shape.id()];
            self.send_gpud_fire_forget(&frame)
        };
        if !selected {
            self.upload_cursor_bitmap_to_gpud();
        }
        // The controller's layer shows the new sprite by itself; the SW/GL cursor needs its
        // region repainted without waiting for the next move.
        if self.hw_cursor_active {
            return;
        }
        crate::compositor::frame_causes::shape();
        self.queue_cursor_damage(
            self.state.cursor_x,
            self.state.cursor_y,
            self.state.cursor_x,
            self.state.cursor_y,
        );
    }

    /// Push every pointer shape into gpud's shape cache once (right after the
    /// cursor is armed). 18-byte header + 4KB sprite per shape, bounded sends;
    /// the 1-byte OK acks drain harmlessly. On any failure the cache is marked
    /// un-pushed and shape changes keep using the blocking upload path.
    pub(super) fn push_cursor_shape_cache_to_gpud(&mut self) {
        if self.shape_cache_pushed || !self.ensure_gpud_client() {
            return;
        }
        let set = self.cursor_set();
        for shape in CursorShape::ALL {
            let (bitmap, w, h, hot_x, hot_y) = shape.sprite(set);
            let bgra_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if bgra_len == 0 || bgra_len > bitmap.len() {
                return;
            }
            let total = 18usize.saturating_add(bgra_len);
            let mut frame: alloc::vec::Vec<u8> = alloc::vec![0u8; total];
            frame[0] = GPU_UPLOAD_CURSOR_SHAPE_OP;
            frame[1] = shape.id();
            frame[2..6].copy_from_slice(&w.to_le_bytes());
            frame[6..10].copy_from_slice(&h.to_le_bytes());
            frame[10..14].copy_from_slice(&(hot_x.max(0) as u32).to_le_bytes());
            frame[14..18].copy_from_slice(&(hot_y.max(0) as u32).to_le_bytes());
            frame[18..total].copy_from_slice(&bitmap[..bgra_len]);
            // Bounded wait: five 4KB frames in a row can transiently fill the
            // queue; a short timeout absorbs that without stalling the loop.
            let sent = {
                let Some(client) = self.gpud_client.as_ref() else {
                    return;
                };
                client.send(&frame, Wait::Blocking).is_ok()
            };
            // Give gpud a chance to drain + ack between sprites.
            self.drain_gpud_replies();
            if !sent {
                let _ = debug_println("windowd: cursor shape cache push failed");
                return;
            }
        }
        // Loading-ring frames ride the same cache (slots RING_SLOT_BASE..):
        // uploaded once, cycled with the 2-byte SELECT while a launch waits.
        for (i, bitmap) in set.ring.iter().enumerate() {
            let (w, h) = (32u32, 32u32);
            let hot = 16u32;
            let bgra_len = (w * h * 4) as usize;
            if bgra_len > bitmap.len() {
                return;
            }
            let total = 18usize + bgra_len;
            let mut frame: alloc::vec::Vec<u8> = alloc::vec![0u8; total];
            frame[0] = GPU_UPLOAD_CURSOR_SHAPE_OP;
            frame[1] = RING_SLOT_BASE + i as u8;
            frame[2..6].copy_from_slice(&w.to_le_bytes());
            frame[6..10].copy_from_slice(&h.to_le_bytes());
            frame[10..14].copy_from_slice(&hot.to_le_bytes());
            frame[14..18].copy_from_slice(&hot.to_le_bytes());
            frame[18..total].copy_from_slice(&bitmap[..bgra_len]);
            let sent = {
                let Some(client) = self.gpud_client.as_ref() else {
                    return;
                };
                client.send(&frame, Wait::Blocking).is_ok()
            };
            self.drain_gpud_replies();
            if !sent {
                let _ = debug_println("windowd: cursor ring cache push failed");
                return;
            }
        }
        self.shape_cache_pushed = true;
        let _ = debug_println("windowd: cursor shape cache pushed");
    }

    /// The pointer variant the active theme shows (TASK-0353 P8): the black set on a light theme,
    /// the white one on a dark theme.
    pub(super) fn cursor_set(&self) -> &'static CursorSet {
        crate::cursor_assets::for_light(self.theme_mode == crate::theme::ThemeMode::Light)
    }

    /// The theme changed: gpud's shape cache takes the theme's variant and the pointer shows it at
    /// once — the shapes and the ring frames are pushed again, the current shape (or the ring's
    /// frame) is selected anew and a software pointer's rectangle is presented. A cache not pushed
    /// yet has nothing to swap: its first push takes the theme's set.
    pub(super) fn apply_cursor_theme(&mut self) {
        if !self.shape_cache_pushed {
            return;
        }
        self.shape_cache_pushed = false;
        self.push_cursor_shape_cache_to_gpud();
        if !self.shape_cache_pushed {
            return; // the push failed: shape changes fall back to the upload path
        }
        let slot = if self.cursor_ring_active {
            RING_SLOT_BASE + self.cursor_ring_frame
        } else {
            self.cursor_shape.id()
        };
        let _ = self.send_gpud_fire_forget(&[GPU_SELECT_CURSOR_SHAPE_OP, slot]);
        let (x, y) = (self.state.cursor_x, self.state.cursor_y);
        self.queue_cursor_damage(x, y, x, y);
        let _ = debug_println(&alloc::format!(
            "windowd: cursor theme (mode={} set={})",
            self.theme_mode.as_str(),
            self.cursor_set().name
        ));
    }

    /// A launch started (app or post-login shell): show the animated wait
    /// ring until the fresh window's surface arrives (or the failsafe
    /// deadline passes — a crashing launch must never wedge the pointer).
    pub(crate) fn begin_cursor_wait(&mut self) {
        let now = nexus_abi::nsec().unwrap_or(0);
        self.cursor_wait_n = self.cursor_wait_n.saturating_add(1);
        self.cursor_wait_deadline_ns = now.saturating_add(CURSOR_WAIT_TIMEOUT_NS);
    }

    /// A fresh launch produced its surface: one waiter done.
    pub(crate) fn end_cursor_wait(&mut self) {
        self.cursor_wait_n = self.cursor_wait_n.saturating_sub(1);
    }

    /// The wait ring's advance, run once per loop pass: one 2-byte fire-and-forget SELECT (and
    /// the pointer rect's damage for a software pointer) per ring STEP (~90 ms), nothing between
    /// steps. The loop's one-shot wake (`crate::wake_clock`, armed by `pump_clock`) brings the
    /// next step, never a present's completion: on a display without a vertical blank those
    /// return in microseconds, and the ring spun and starved the app it waited for. Returns
    /// whether the ring is live. The wait ends when the launched surface arrives or
    /// abilitymgr's reply says the launch failed (`drain_launch_replies`); the failsafe
    /// deadline only bounds a launch that produced neither.
    pub(crate) fn cursor_wait_tick(&mut self, now_ns: u64) -> bool {
        if self.cursor_wait_n > 0 && now_ns > self.cursor_wait_deadline_ns {
            self.cursor_wait_n = 0; // failsafe: the launch never surfaced
            let _ = debug_println("windowd: wait ring ended (by=failsafe)");
            // TASK-0336: a starting surface whose launch never surfaced closes with it.
            self.close_starting_surfaces();
        }
        if self.cursor_wait_n == 0 {
            if self.cursor_ring_active {
                // Restore the real pointer shape.
                self.cursor_ring_active = false;
                let id = self.cursor_shape.id();
                let _ = self.send_gpud_fire_forget(&[GPU_SELECT_CURSOR_SHAPE_OP, id]);
                self.queue_cursor_damage(
                    self.state.cursor_x,
                    self.state.cursor_y,
                    self.state.cursor_x,
                    self.state.cursor_y,
                );
                let _ = debug_println("windowd: cursor ring off");
            }
            return false;
        }
        if !self.shape_cache_pushed {
            // A boot-load send timeout left the cache unfilled — retry now
            // (guarded internally; a launch wait is the moment it's needed).
            self.push_cursor_shape_cache_to_gpud();
            if !self.shape_cache_pushed {
                return false; // still no sprites at gpud — plain wait
            }
        }
        let (step, _) = crate::wake_clock::ring_step(now_ns, CURSOR_RING_STEP_NS, RING_FRAMES);
        if !self.cursor_ring_active || step != self.cursor_ring_frame {
            if !self.cursor_ring_active {
                let _ = debug_println("windowd: cursor ring on");
            }
            self.cursor_ring_active = true;
            self.cursor_ring_frame = step;
            let _ =
                self.send_gpud_fire_forget(&[GPU_SELECT_CURSOR_SHAPE_OP, RING_SLOT_BASE + step]);
            // A pointer layer of the display's own shows the sprite as selected; one drawn by
            // gpud's pass needs the pointer rect presented.
            if !self.hw_cursor_active {
                self.queue_cursor_damage(
                    self.state.cursor_x,
                    self.state.cursor_y,
                    self.state.cursor_x,
                    self.state.cursor_y,
                );
            }
        }
        true
    }

    /// When the wait ring owes the loop a wake: its next sprite or its failsafe, whichever comes
    /// first (`None` while no launch waits).
    pub(crate) fn cursor_wait_wake_ns(&self, now_ns: u64) -> Option<u64> {
        if self.cursor_wait_n == 0 {
            return None;
        }
        let (_, next) = crate::wake_clock::ring_step(now_ns, CURSOR_RING_STEP_NS, RING_FRAMES);
        crate::wake_clock::earliest(
            Some(next),
            Some(self.cursor_wait_deadline_ns.saturating_add(1)),
        )
    }

    pub(super) fn upload_cursor_bitmap_to_gpud(&mut self) {
        if !self.ensure_gpud_client() {
            return;
        }
        let (bitmap, w, h, hot_x, hot_y) = self.cursor_shape.sprite(self.cursor_set());
        let bgra_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if bgra_len == 0 || bgra_len > bitmap.len() {
            return;
        }
        // Frame: [opcode(1)] + [w(4)] + [h(4)] + [hot_x(4)] + [hot_y(4)] + [bgra]
        let total = 17usize.saturating_add(bgra_len);
        let mut frame: alloc::vec::Vec<u8> = alloc::vec![0u8; total];
        frame[0] = GPU_UPLOAD_CURSOR_OP;
        frame[1..5].copy_from_slice(&w.to_le_bytes());
        frame[5..9].copy_from_slice(&h.to_le_bytes());
        frame[9..13].copy_from_slice(&(hot_x.max(0) as u32).to_le_bytes());
        frame[13..17].copy_from_slice(&(hot_y.max(0) as u32).to_le_bytes());
        frame[17..total].copy_from_slice(&bitmap[..bgra_len]);
        // The answer (magic-tagged, RFC-0093 §5) is waited for here, bounded: every other
        // reply that arrives first is kept and handled as what it is (a present's ack is
        // credited by seq, never taken for the pointer's), and past the bound the answer is
        // handled by the drain like any reply (`on_cursor_reply`). Only this first upload
        // waits; later shape changes are 2-byte selects against gpud's cache.
        // (`windowd: cursor upload failed` on the board came from a cap of four early replies.)
        self.drain_gpud_replies();
        let Some(client) = self.gpud_client.as_ref() else {
            return;
        };
        if client.send(&frame, Wait::Blocking).is_err() {
            let _ = debug_println("windowd: cursor upload send failed");
            return;
        }
        let mut early: [([u8; 8], usize); UPLOAD_EARLY_REPLIES] =
            [([0; 8], 0); UPLOAD_EARLY_REPLIES];
        let mut early_n = 0usize;
        let mut flags: Option<u32> = None;
        let mut reply = [0u8; 8];
        while early_n < UPLOAD_EARLY_REPLIES {
            match self.recv_gpud(Wait::Blocking, &mut reply) {
                Ok(n) if n >= 1 => {
                    let payload = if n >= 5 {
                        u32::from_le_bytes([reply[1], reply[2], reply[3], reply[4]])
                    } else {
                        0
                    };
                    if reply[0] == GPUD_STATUS_OK
                        && nexus_display_proto::is_cursor_reply_magic(payload)
                    {
                        flags = Some(payload);
                        break;
                    }
                    early[early_n] = (reply, n.min(reply.len()));
                    early_n += 1;
                }
                _ => break,
            }
        }
        for (buf, n) in early.iter().take(early_n) {
            let _ = self.handle_gpud_reply(&buf[..*n]);
        }
        if let Some(flags) = flags {
            self.on_cursor_reply(flags);
        }
    }

    /// gpud answered a cursor upload: `flags` names the path (the controller's layer, the GL
    /// procedural cursor, or the software sprite) — the pointer path is armed from here.
    pub(super) fn on_cursor_reply(&mut self, flags: u32) {
        const CURSOR_REPLY_HW: u32 = nexus_display_proto::CURSOR_REPLY_HW;
        const CURSOR_REPLY_GL: u32 = nexus_display_proto::CURSOR_REPLY_GL;
        let hw = flags == CURSOR_REPLY_HW;
        let gl = flags == CURSOR_REPLY_GL;
        let changed = hw != self.hw_cursor_active || gl != self.gl_cursor_active;
        self.hw_cursor_active = hw;
        self.gl_cursor_active = gl;
        // Only log on a state TRANSITION — cursor replies can arrive per
        // move, and an unconditional print here would flood the UART log.
        if changed {
            let _ = debug_println(if hw {
                "windowd: hw cursor on"
            } else if gl {
                "windowd: gl procedural cursor on"
            } else {
                "windowd: cursor bitmap uploaded (sw)"
            });
        }
        if gl {
            // Procedural GL cursor: place it once at the current pointer.
            // Moves then ship OP_MOVE_CURSOR + a present-damage (handled
            // in `apply_input_state`) so the build-up present re-renders it.
            self.send_cursor_move_to_gpud();
        }
        // Cursor path is armed and alive: pre-fill gpud's shape cache
        // once so later shape changes are 2-byte selects (no blocking
        // re-upload per window-edge crossing). Guarded internally.
        self.push_cursor_shape_cache_to_gpud();
        if hw {
            // Place the overlay at the current pointer position.
            self.send_cursor_move_to_gpud();
            // The first present blended the software cursor into the
            // display plane before the overlay was armed — restore that
            // region from Plane 1 once so the baked sprite disappears.
            let cx = (self.state.cursor_x - self.cursor_hot.0).max(0) as u32;
            let cy = (self.state.cursor_y - self.cursor_hot.1).max(0) as u32;
            self.queue_gpu_blit_rect(DamageRect {
                x: cx,
                y: cy,
                width: self.cursor_width.max(1),
                height: self.cursor_height.max(1),
            });
        }
    }

    /// Upload the real Lucide icon sprite to gpud once (TASK #61 "real icon
    /// layer"). gpud composites it as a GPU sprite layer on the virgl scanout,
    /// reusing the cursor's texture/sprite-layer plumbing. Blocking send (a
    /// one-shot at startup) + a brief reply drain so the 1-byte ack doesn't leak
    /// into the present pipeline; positioned near the top-left of the desktop.
    #[allow(dead_code)] // retained for the P3 topbar app icon; test sprite retired
    pub(super) fn upload_icon_to_gpud(&mut self) {
        if !self.ensure_gpud_client() {
            return;
        }
        let bitmap = crate::assets::SHELL_ICON_BGRA;
        let w = crate::assets::SHELL_ICON_WIDTH;
        let h = crate::assets::SHELL_ICON_HEIGHT;
        let bgra_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if bgra_len == 0 || bgra_len > bitmap.len() {
            return;
        }
        let dst_x: u32 = 48;
        let dst_y: u32 = 48;
        // On-screen size = the logical icon size; the texture is rendered at 2×
        // (supersampled) and GPU-downscaled to this, so it's crisp.
        let dst_w: u32 = crate::assets::SHELL_ICON_LOGICAL;
        let dst_h: u32 = crate::assets::SHELL_ICON_LOGICAL;
        // Frame: [op] + [tex_w] + [tex_h] + [dst_x] + [dst_y] + [dst_w] + [dst_h] + [bgra]
        let total = 25usize.saturating_add(bgra_len);
        let mut frame: alloc::vec::Vec<u8> = alloc::vec![0u8; total];
        frame[0] = GPU_UPLOAD_ICON_OP;
        frame[1..5].copy_from_slice(&w.to_le_bytes());
        frame[5..9].copy_from_slice(&h.to_le_bytes());
        frame[9..13].copy_from_slice(&dst_x.to_le_bytes());
        frame[13..17].copy_from_slice(&dst_y.to_le_bytes());
        frame[17..21].copy_from_slice(&dst_w.to_le_bytes());
        frame[21..25].copy_from_slice(&dst_h.to_le_bytes());
        frame[25..total].copy_from_slice(&bitmap[..bgra_len]);
        self.drain_gpud_replies();
        let Some(client) = self.gpud_client.as_ref() else {
            return;
        };
        if client.send(&frame, Wait::Blocking).is_err() {
            let _ = debug_println("windowd: shell icon upload failed");
            return;
        }
        // Drain the 1-byte status ack (present acks seen meanwhile are accounted).
        let mut reply = [0u8; 8];
        for _ in 0..4 {
            match self.recv_gpud(Wait::Blocking, &mut reply) {
                Ok(n) if n >= 1 && reply[0] == GPUD_STATUS_OK => break,
                _ => break,
            }
        }
        let _ = debug_println("windowd: shell icon uploaded");
    }

    /// Hardware-cursor hot path: ship the pointer position to gpud's cursor
    /// queue. Fire-and-forget — the 1-byte ack is drained asynchronously and
    /// never touches the present pipeline. No composite, no blit, no present.
    pub(super) fn send_cursor_move_to_gpud(&mut self) {
        let x = self.state.cursor_x.clamp(0, self.mode.width.saturating_sub(1) as i32);
        let y = self.state.cursor_y.clamp(0, self.mode.height.saturating_sub(1) as i32);
        // A capture is taking the pointer out of the frame: gpud's "no pointer" position.
        let (x, y) = if self.capture.pointer_hidden() { (-1, -1) } else { (x, y) };
        let mut frame = [0u8; 9];
        frame[0] = GPU_MOVE_CURSOR_OP;
        frame[1..5].copy_from_slice(&x.to_le_bytes());
        frame[5..9].copy_from_slice(&y.to_le_bytes());
        let _ = self.send_gpud_fire_forget(&frame);
    }

    pub(super) fn merged_cursor_damage_rect(
        &self,
        old_cursor_x: i32,
        old_cursor_y: i32,
        new_cursor_x: i32,
        new_cursor_y: i32,
    ) -> Option<DamageRect> {
        let old_rect = cursor_damage_rect(
            old_cursor_x,
            old_cursor_y,
            self.cursor_width,
            self.cursor_height,
            self.mode.width,
            self.mode.height,
        );
        let new_rect = cursor_damage_rect(
            new_cursor_x,
            new_cursor_y,
            self.cursor_width,
            self.cursor_height,
            self.mode.width,
            self.mode.height,
        );
        match (old_rect, new_rect) {
            (Some(old_rect), Some(new_rect)) => Some(old_rect.merge(new_rect)),
            (Some(rect), None) | (None, Some(rect)) => Some(rect),
            (None, None) => None,
        }
    }

    pub(super) fn queue_cursor_damage(
        &mut self,
        old_cursor_x: i32,
        old_cursor_y: i32,
        new_cursor_x: i32,
        new_cursor_y: i32,
    ) {
        if let Some(rect) =
            self.merged_cursor_damage_rect(old_cursor_x, old_cursor_y, new_cursor_x, new_cursor_y)
        {
            // Cursor-only damage: no CPU recomposite. Merge into the dedicated
            // cursor track so flush blits it from the (cursor-free) retained plane
            // and overlays the pointer — pure GPU, no panel/text re-render.
            self.note_frame_owed();
            self.tile_map.mark_rect(rect);
            self.pending_cursor_rect = Some(match self.pending_cursor_rect {
                Some(existing) => existing.merge(rect),
                None => rect,
            });
        }
    }
}
