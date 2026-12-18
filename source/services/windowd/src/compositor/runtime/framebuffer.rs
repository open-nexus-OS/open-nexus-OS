// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: windowd compositor runtime — framebuffer/VMO registration, the first-frame handoff to gpud, and bootstrap-frame writes.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: No tests (behavior covered via windowd QEMU smoke + host integration)
//!
//! Split out of `runtime/mod.rs` (TASK-0063 modularization). A child module of
//! `runtime`, so these `impl DisplayServerRuntime` methods read the runtime's
//! private fields directly; previously-private methods are widened to
//! `pub(super)` so the parent and sibling submodules can still call them.

use super::*;

impl DisplayServerRuntime {
    /// The visible mode windowd composes and hit-tests in — gpud's grant (RFC-0098 C7); inputd
    /// asks for it once (`OP_GET_DISPLAY_SPACE`).
    pub(crate) fn visible_mode(&self) -> (u32, u32) {
        (self.mode.width, self.mode.height)
    }

    /// Phase 6c: Write source frame (wallpaper) to VMO bottom half once.
    /// Moves 4MB of pixel data from control-plane heap to data-plane VMO.
    /// Banded: ROW_WRITE_CHUNK rows per `vmo_write` (same pattern as
    /// `write_fast_bootstrap_frame`) instead of one syscall per row — the
    /// wallpaper is 800 rows, and 800 kernel round-trips sat on windowd's
    /// first-frame path.
    pub(crate) fn write_source_frame_to_vmo(&mut self) -> Result<(), WindowdError> {
        let Some(handle) = self.framebuffer else {
            return Ok(());
        };
        if self.source_frame.pixels.is_empty()
            || self.source_frame.width == 0
            || self.source_frame.height == 0
        {
            return Ok(());
        }
        let src_stride = self.source_frame.stride as usize;
        let dst_stride = DISPLAY_WIDTH as usize * 4;
        let copy_len = (self.source_frame.width as usize * 4).min(src_stride).min(dst_stride);
        let rows = self.source_frame.height.min(DISPLAY_HEIGHT) as usize;
        let mut band_start = 0usize;
        while band_start < rows {
            let band_end = (band_start + ROW_WRITE_CHUNK).min(rows);
            let band_rows = band_end - band_start;
            let band_bytes = band_rows * dst_stride;
            let band = &mut self.band_scratch[..band_bytes];
            band.fill(0);
            for row_idx in 0..band_rows {
                let mut decode_buf = [0u8; crate::compositor::source::MAX_SOURCE_W * 4];
                let src_row = crate::compositor::source::source_row(
                    &self.source_frame,
                    band_start + row_idx,
                    &mut decode_buf,
                )?;
                band[row_idx * dst_stride..row_idx * dst_stride + copy_len]
                    .copy_from_slice(&src_row[..copy_len]);
            }
            vmo_write(handle, band_start * dst_stride, band)
                .map_err(|_| WindowdError::BufferLengthMismatch)?;
            band_start = band_end;
        }
        Ok(())
    }

    /// Phase 1 of framebuffer registration: store the VMO handle and set
    /// display-ready flags. Returns immediately so the IPC response
    /// is not blocked by the expensive first-frame write.
    ///
    /// Phase 2 (write_current_frame + marker emissions) happens deferred
    /// via `process_deferred_framebuffer_write()`.
    pub(crate) fn register_framebuffer_vmo(&mut self, handle: Handle) {
        self.framebuffer = Some(handle);
        self.framebuffer_pending_first_write = true;
        let next = self.first_handoff_id.wrapping_add(1);
        self.first_handoff_id = if next == 0 { 1 } else { next };
        self.first_handoff_frame_written = false;
        self.first_handoff_bootstrap_markers_emitted = false;
        self.first_handoff_attach_acked = false;
        self.first_handoff_present_sent = false;
    }

    /// Phase D.1: true while first-frame handoff is still in progress.
    pub(crate) fn is_handoff_pending(&self) -> bool {
        self.framebuffer_pending_first_write
    }

    /// Phase 2 of framebuffer registration: write the first composed frame into the
    /// framebuffer gpud granted, emit the bootstrap markers, then attach (gpud scans it out).
    pub(crate) fn process_deferred_framebuffer_write(&mut self) -> u8 {
        if !self.framebuffer_pending_first_write {
            return STATUS_OK;
        }
        if self.framebuffer.is_none() {
            let _ = debug_println("windowd: ERROR framebuffer missing during handoff");
            self.framebuffer_pending_first_write = false;
            return STATUS_MALFORMED;
        }

        if !self.first_handoff_frame_written {
            if let Err(err) = self.write_current_frame() {
                let _ = debug_println(&alloc::format!(
                    "windowd: ERROR first-frame write failed err={:?}",
                    err
                ));
                self.framebuffer_pending_first_write = false;
                return STATUS_MALFORMED;
            }
            self.first_handoff_frame_written = true;
        }

        if !self.first_handoff_bootstrap_markers_emitted {
            let _ = debug_println(LAYOUT_ENGINE_ON_MARKER);
            let _ = debug_println(TEXT_WRAPPING_ON_MARKER);
            let _ = debug_println(DISPLAY_BOOTSTRAP_MARKER);
            let _ = debug_println(&display_mode_marker(self.mode.width, self.mode.height));
            let _ = debug_println(VISIBLE_BACKEND_MARKER);
            let _ = debug_println(COMPOSE_READY_MARKER);
            let _ = debug_println(PRESENT_QUEUED_MARKER);
            self.first_handoff_bootstrap_markers_emitted = true;
        }

        // Reactive handoff: block until gpud accepts the VMO (no polling).
        if !self.first_handoff_attach_acked {
            self.do_handoff_attach_blocking();
        }

        // TASK-0324 P7-b: the SYNCHRONOUS session probe that stood here (TASK-0065B: "the
        // first revealed frame shows the greeter") is deleted. Under RFC-0093 §3 sessiond is
        // a `SessionStart` service and starts only after windowd reports `DisplayReady`,
        // which happens below — so the probe could never succeed by construction (the P6-b/c
        // pixel proof measured exactly that), and with clock-free asks it deadlocked the
        // boot. The cadenced probe in the main loop owns the decision until P7-c makes
        // sessiond push it.
        if self.first_handoff_attach_acked && !self.first_handoff_present_sent {
            // Theme/accent/shell-mode boot restore is EVENT-DRIVEN now
            // (RFC-0083): the watch registration burst delivers the persisted
            // values as ordinary settings events; code defaults hold until
            // they land. The synchronous handoff GET + 24x250ms probe are gone.
        }

        // Reactive present: blit the full retained scene to the display plane and
        // overlay the cursor, then block until ack. The CPU composite above wrote
        // the scene into Plane 1; this CB copies it to Plane 2 (display) so the
        // first frame is identical to every steady-state frame (one code path).
        if !self.first_handoff_present_sent {
            let full = DamageRect { x: 0, y: 0, width: self.mode.width, height: self.mode.height };
            let mut frame_buf = [0u8; 8192];
            let sent = match self.build_scene_cb_into(
                &[(full, 0)],
                &mut frame_buf[nexus_display_proto::PRESENT_HEADER_LEN..],
            ) {
                Ok(written) => Some(self.send_gpud_present(
                    &mut frame_buf[..nexus_display_proto::PRESENT_HEADER_LEN + written],
                )),
                Err(_) => None,
            };
            if sent == Some(true) {
                let _ = debug_println("windowd: handoff present sent");
                self.first_handoff_present_sent = true;
                // Drain the ack reply (kernel delivers it reactively).
                self.drain_gpud_replies();
                // Proof-harness contract (TASK-0055/0055B): first checked
                // present — one full-screen damage rect, sequence 1.
                let _ = debug_println("windowd: present ok (seq=1 dmg=1)");
            } else {
                let _ = debug_println("windowd: handoff present failed");
                self.framebuffer_pending_first_write = false;
                return STATUS_MALFORMED;
            }
        }

        self.state.display_scanout_ready = true;
        // ADR-0062: the display stage is REPORTED by the compositor that owns the scanout, not
        // assumed by init from resume order. windowd is the only sender init accepts.
        #[cfg(nexus_env = "os")]
        nexus_service_entry::stage(nexus_service_topology::Stage::DisplayReady);
        self.refresh_observer_state();
        let _ = debug_println(PRESENT_SCHEDULER_ON_MARKER);
        // Bring-up done (present scheduler on) — flush windowd's folded markers as one
        // `windowd N/N OK <ms>` grid line, then stop folding (later per-frame markers print raw).
        nexus_abi::service_verdict_flush("windowd");
        self.input_markers_emitted.scheduler = true;
        let _ = debug_println(SELFTEST_UI_V2_PRESENT_OK_MARKER);
        self.input_markers_emitted.v2_present = true;
        // TASK-0076B: the desktop is composited and the on-demand window pool
        // is live — mount the DSL demo window now (one-shot; reactive pacing
        // means "retry on a later frame" never fires without damage).
        self.emit_asset_markers();
        // First frame IS a real composition — set verified so emit_v3b_markers()
        // fires. The gate checks v3b_composition_verified before emitting.
        self.v3b_composition_verified = true;
        self.emit_v3b_markers();
        // Upload cursor sprite to gpud for software BlendCursor compositing.
        // This is a software-side sprite (not a hardware cursor resource), so it
        // avoids the QEMU virtio-gpu quirk where UPDATE_CURSOR corrupts RESOURCE_FLUSH.
        if self.state.cursor_svg_visible {
            self.upload_cursor_bitmap_to_gpud();
        }
        // RFC-0093 §5: the desktop is complete — wallpaper in Plane 0, cursor uploaded, first
        // frame presented. The reveal itself waits for the session's first desktop-surface
        // frame (`note_desktop_content`, TASK-0065B): the revealed frame contains the login,
        // the desktop never flashes before it. The ack of the reveal frame is
        // `STATUS_REVEALED`, and only on it do the "visible" markers print (`on_revealed`).
        if self.reveal_gate.display_complete() {
            self.request_reveal();
        }
        // The standalone test icon sprite (TASK #61) is retired — the shell's
        // chrome (topbar + chat) is the real UI now. `upload_icon_to_gpud`
        // remains available for when the topbar hosts a real app icon (P3).
        self.framebuffer_pending_first_write = false;
        STATUS_OK
    }

    /// The desktop surface (the session's greeter or shell) presented a frame: the FIRST such
    /// frame completes the reveal condition — the reveal frame built right here composes it
    /// (its buffer's newest slot, RFC-0114).
    pub(super) fn note_desktop_content(&mut self) {
        if self.reveal_gate.session_content() {
            self.request_reveal();
        }
    }

    /// RFC-0093 §5: report the desktop complete (`OP_REVEAL`, fire-and-forget) and present
    /// once more. gpud reveals on that present and acks it `STATUS_REVEALED`.
    pub(super) fn request_reveal(&mut self) {
        let sent = {
            let Some(client) = self.gpud_client.as_ref() else {
                let _ = debug_println("windowd: FAIL reveal no gpud client");
                return;
            };
            client.send(&[nexus_display_proto::OP_REVEAL], Wait::NonBlocking).is_ok()
        };
        if !sent {
            let _ = debug_println("windowd: FAIL reveal send");
            return;
        }
        self.presents.request_reveal();
        let full = DamageRect { x: 0, y: 0, width: self.mode.width, height: self.mode.height };
        let mut frame_buf = [0u8; 8192];
        let ok = match self.build_scene_cb_into(
            &[(full, 0)],
            &mut frame_buf[nexus_display_proto::PRESENT_HEADER_LEN..],
        ) {
            Ok(written) => self.send_gpud_present(
                &mut frame_buf[..nexus_display_proto::PRESENT_HEADER_LEN + written],
            ),
            Err(_) => false,
        };
        if !ok {
            // Backpressured: the present loop's next full frame reveals instead.
            self.queue_dirty_rect(full, Origin::unknown(Cause::Shell));
        }
        // The ack lands on a later drain; `on_revealed` prints the visible markers then.
        self.drain_gpud_replies();
    }

    /// The ack of the frame that revealed the desktop arrived (`STATUS_REVEALED`). Everything
    /// that claims "visible" prints HERE, on a pixel-backed event, and nowhere else —
    /// `display: first scanout ok` used to print before the cursor was even uploaded.
    pub(super) fn on_revealed(&mut self, seq: u32) {
        if !self.presents.take_reveal() {
            let _ = debug_println(&alloc::format!("windowd: FAIL reveal ack seq={seq} unexpected"));
            return;
        }
        let _ = debug_println(&alloc::format!("windowd: desktop revealed (seq={seq})"));
        // The desktop is on the glass: its motions (the greeter's entrances) start with the next
        // frame, which this completion owes them (`on_frame_completed`).
        self.reveal_gate.revealed();
        self.state.systemui_first_frame_visible = true;
        self.refresh_observer_state();
        let _ = debug_println(DISPLAY_FIRST_SCANOUT_MARKER);
        let _ = debug_println(SYSTEMUI_FIRST_FRAME_VISIBLE_MARKER);
        // ADR-0062: the shell is on screen — the last rung of the boot-stage fence.
        #[cfg(nexus_env = "os")]
        nexus_service_entry::stage(nexus_service_topology::Stage::ShellVisible);
        let _ = debug_println(PRESENT_VISIBLE_MARKER);
        let _ = debug_println(SELFTEST_UI_VISIBLE_PRESENT_MARKER);
    }

    /// Reactive handoff (RFC-0093 §5 as amended by RFC-0098 C7): the first frame is in the
    /// framebuffer gpud GRANTED — ask gpud to scan it out and block until acknowledged. No cap
    /// moves (the framebuffer is gpud's); no polling — the kernel wakes us on gpud's reply.
    pub(super) fn do_handoff_attach_blocking(&mut self) {
        if !self.ensure_gpud_client() {
            let _ = debug_println("windowd: handoff no gpud client");
            return;
        }
        let frame = encode_gpud_attach_frame(self.first_handoff_id);
        let send_ok = {
            let Some(client) = self.gpud_client.as_ref() else {
                return;
            };
            match nexus_ipc::exchange::send_request(client.slots().0, &frame) {
                Ok(()) => true,
                Err(e) => {
                    log_gpud_cap_error("windowd: handoff attach send failed", e, client.slots().0);
                    self.gpud_client = None;
                    false
                }
            }
        };
        if !send_ok {
            return;
        }
        let _ = debug_println("windowd: handoff attach sent");
        // Block until gpud responds — fully reactive, no polling.
        let ack_ok = {
            let mut reply = [0u8; 64];
            // The attach ack, matched: a stray a dead predecessor left (RFC-0112) is dropped.
            let mut answer = Err(nexus_ipc::IpcError::Unsupported);
            for _ in 0..nexus_ipc::exchange::STRAYS_MAX {
                answer = self.recv_gpud(Wait::Blocking, &mut reply);
                match answer {
                    Ok(n)
                        if nexus_display_proto::decode_attach_ack(&reply[..n.min(64)])
                            .is_none() => {}
                    _ => break,
                }
            }
            match answer {
                Ok(n) => match nexus_display_proto::decode_attach_ack(&reply[..n.min(64)]) {
                    Some(ack) if ack.status == GPUD_STATUS_OK => {
                        // RFC-0093 §5: the ack's mode is EVIDENCE — the source is the mode
                        // gpud granted with the framebuffer (RFC-0098 C7). A disagreement is named:
                        // windowd would otherwise hit-test in a space gpud does not scan out.
                        let acked = (u32::from(ack.mode_w), u32::from(ack.mode_h));
                        if acked != (self.mode.width, self.mode.height) {
                            let _ = debug_println(&alloc::format!(
                                "windowd: FAIL attach ack mode {}x{} vs {}x{}",
                                acked.0,
                                acked.1,
                                self.mode.width,
                                self.mode.height
                            ));
                        }
                        true
                    }
                    Some(_) => false,
                    None => {
                        let _ = debug_println("windowd: FAIL attach ack without mode");
                        false
                    }
                },
                Err(e) => {
                    log_gpud_ipc_error("windowd: handoff ack recv failed", e);
                    self.gpud_client = None;
                    false
                }
            }
        };
        if ack_ok {
            let _ = debug_println("windowd: handoff attach ack");
            // Proof-harness contract (TASK-0055B): the acked VMO handoff is
            // exactly what this marker asserts.
            let _ = debug_println("windowd: fb handoff to gpud ok");
            self.first_handoff_attach_acked = true;
        } else {
            let _ = debug_println("windowd: handoff attach ack bad status");
        }
    }

    /// (Bootstrap fast-path variant superseded by the reveal-latch flow; keeps
    /// the documented pre-handoff frame contract.)
    #[allow(dead_code)]
    pub(super) fn write_fast_bootstrap_frame(&mut self) -> Result<(), WindowdError> {
        let Some(handle) = self.framebuffer else {
            return Ok(());
        };
        let row_len = self.mode.stride as usize;
        let width = self.mode.width as usize;
        let height = self.mode.height as usize;
        if row_len < width.saturating_mul(4) {
            return Err(WindowdError::BufferLengthMismatch);
        }

        let win_w = 820usize;
        let win_h = 460usize;
        let win_x = (width.saturating_sub(win_w)) / 2;
        let win_y = (height.saturating_sub(win_h)) / 2;
        let title_h = 56usize;

        let bg = [18u8, 18u8, 18u8, 255u8];
        let panel = [42u8, 46u8, 54u8, 255u8];
        let bar = [64u8, 74u8, 92u8, 255u8];
        let border = [84u8, 106u8, 144u8, 255u8];

        let mut band_start = 0usize;
        while band_start < height {
            let band_end = (band_start + ROW_WRITE_CHUNK).min(height);
            let band_rows = band_end - band_start;
            let band_bytes = band_rows * row_len;
            let band = &mut self.band_scratch[..band_bytes];
            band.fill(0);
            for row_idx in 0..band_rows {
                let y = band_start + row_idx;
                let row = &mut band[row_idx * row_len..(row_idx + 1) * row_len];
                for px in row[..width * 4].chunks_exact_mut(4) {
                    px.copy_from_slice(&bg);
                }
                if y >= win_y && y < win_y + win_h {
                    let in_border_y = y == win_y || y + 1 == win_y + win_h;
                    for x in win_x..(win_x + win_w) {
                        let idx = x * 4;
                        let in_border_x = x == win_x || x + 1 == win_x + win_w;
                        let color = if in_border_x || in_border_y {
                            border
                        } else if y < win_y + title_h {
                            bar
                        } else {
                            panel
                        };
                        row[idx..idx + 4].copy_from_slice(&color);
                    }
                }
            }
            vmo_write(handle, DISPLAY_OFFSET_BYTES + band_start * row_len, band)
                .map_err(|_| WindowdError::BufferLengthMismatch)?;
            band_start = band_end;
        }
        Ok(())
    }
}
