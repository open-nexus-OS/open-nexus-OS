// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: windowd compositor runtime — shell POLICY plumbing: runtime
//! shell-config apply, app-launch requests to abilitymgr, theme apply/persist.
//! The legacy chrome renderers (topbar/sidepanel/dropdown/Apps menu) are
//! DELETED per the cleanup map — that UI is the DSL shell app-host's.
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
    /// Apply a new shell configuration at runtime (the SystemUI-driven shell
    /// switch). Updates `shell_config`, re-renders + re-composites the chrome
    /// (topbar / side panel appear or disappear with `desktop_chrome`), closes the
    /// Apps dropdown (its topbar may vanish), and damages the chrome regions so
    /// both the virgl (rebuild-every-present) and mmio (damage-driven) paths show
    /// the new shell. Emits a marker for boot verification.
    pub(super) fn apply_shell_config(&mut self, cfg: systemui::ShellConfig) {
        let _ = debug_println(&alloc::format!(
            "windowd: shell switch product={} shell={} kind={} chrome={} locked={}",
            cfg.product_id,
            cfg.shell_id,
            cfg.shell_kind,
            cfg.desktop_chrome,
            cfg.locked,
        ));
        self.shell_config = cfg;
        // The chrome IS the DSL shell app-host's surface now — a shell switch
        // just changes policy (chrome flag, lockdown) and repaints everything.
        // Apps re-select their `ui/platform/<profile>/` arms via the RFC-0083
        // snapshot (reemit, no remount).
        self.presentation_changed();
        self.queue_full_frame_damage();
    }

    /// `OP_SURFACE_CONTROL` from a shell surface: windowd is the single
    /// presentation authority — apply the change LIVE, then persist via
    /// settingsd (the native-toggle path; a DSL Control Center can never
    /// desynchronize the compositor). Unknown controls are reported, not
    /// silently dropped.
    ///
    /// RFC-0086: every `CONTROL_WIN_*` verb acts on a window of the SENDER's own — the app
    /// window the frame names whose captured `owner_sid` is the kernel sender id (execd names
    /// app-hosts `app:<id>` via exec_vmo), resolved by `control_gate::own_window` (host-tested).
    /// The frame's surface id selects among the sender's windows (two processes of one app share
    /// one identity); `value` carries only the verb's argument.
    pub(crate) fn handle_surface_control(&mut self, frame: &[u8], sender_sid: u64) {
        use nexus_display_proto::client_surface as wire;
        let Some((control, value, surface_id)) = wire::decode_surface_control(frame) else {
            let _ = debug_println("WINDOWD: FAIL control (malformed)");
            return;
        };
        let own = crate::control_gate::own_window(
            self.apps.iter().map(|a| a.surface_id.map(|id| (id, a.owner_sid))),
            sender_sid,
            surface_id,
        );
        match control {
            // RFC-0083 P5: CONTROL_THEME / CONTROL_THEME_ACCENT /
            // CONTROL_SHELL_PROFILE are RETIRED — settings writes go to
            // settingsd (the one authority) and arrive back as watch events.
            // Their numbers stay reserved in the wire crate; an old sender is
            // answered like any unknown control (reported, not silent).
            wire::CONTROL_LAUNCH_PENDING => {
                // Shell-initiated app launch (svc.ability.launch): show the
                // wait ring until the fresh window's surface arrives.
                self.begin_cursor_wait();
            }
            // App-chrome window controls (window-kit app menu): the sender's own window;
            // minimize/close carry no argument, mode carries a `WIN_MODE_*`. Fail-closed when the
            // sender owns no window.
            wire::CONTROL_WIN_MINIMIZE => {
                let Some(idx) = own else { return Self::no_own_window() };
                if self.apps[idx].intent_level == wire::WIN_LEVEL_OVERLAY {
                    // OSK X (RFC-0075 Phase 8c): dismiss the band — it
                    // stays hidden until the next field tap re-announces.
                    self.osk_dismissed = true;
                    self.update_osk_visibility();
                } else {
                    self.start_minimize_transition(idx);
                }
            }
            wire::CONTROL_WIN_CLOSE => {
                let Some(idx) = own else { return Self::no_own_window() };
                self.start_close_transition(idx);
            }
            wire::CONTROL_WIN_MODE => {
                let Some(idx) = own else { return Self::no_own_window() };
                self.apply_window_mode(idx, value & 0x0F);
            }
            // TASK-0074 D4: the ONE modal verb — `value = on` (0 or 1), for the
            // sender's own window; the flag only steers the routing loops
            // (`modal_gate`), nothing is drawn. The proof rungs ride on the
            // on/off edges (`SELFTEST: ui v10 dialog ok` after a round trip,
            // `… live modal ok` when live presses landed in between).
            wire::CONTROL_WIN_MODAL => {
                let on = value & 1 == 1;
                // The sender's own window: an app slot, or the DESKTOP surface
                // (the shell's modal — it has no sibling windows to gate, the
                // flag records the round trip; `taskbar_gate` is its own-window
                // law). Fail-closed when the sender owns neither.
                let desktop_own = matches!(
                    crate::control_gate::taskbar_gate(self.desktop_owner_sid, sender_sid),
                    crate::control_gate::GateVerdict::Allow
                );
                let (changed, surface) = if let Some(idx) = own {
                    let changed = self.apps[idx].app_modal != on;
                    self.apps[idx].app_modal = on;
                    (changed, self.apps[idx].surface_id.unwrap_or(0))
                } else if let Some(id) = self.desktop_surface_id.filter(|_| desktop_own) {
                    let changed = self.desktop_modal != on;
                    self.desktop_modal = on;
                    (changed, id)
                } else {
                    return Self::no_own_window();
                };
                if changed {
                    let _ = debug_println(&crate::markers::win_modal_marker(surface, on));
                    let live = self.state.pointer_route_live || self.state.keyboard_route_live;
                    let (dialog, live_ok) = self.modal_proof.edge(on, live);
                    if dialog {
                        let _ = debug_println(crate::markers::SELFTEST_UI_V10_DIALOG_OK_MARKER);
                    }
                    if live_ok {
                        let _ = debug_println(crate::markers::SELFTEST_UI_V10_LIVE_MODAL_OK_MARKER);
                    }
                }
            }
            // TASK-0066: the ONE tiling verb — `value = zones::CODE_*` (a zone,
            // Return or an arrangement) for the sender's own window.
            wire::CONTROL_WIN_ZONE => {
                let Some(idx) = own else { return Self::no_own_window() };
                self.apply_zone_code(idx, value & 0x0F);
            }
            wire::CONTROL_WIN_MOVE => {
                // The chromeless-window drag handle: the app's own chrome row
                // took the press and asks windowd to move the window. Anchor
                // the drag at the CURRENT cursor — the press that triggered
                // this — and let the ordinary pointer path do the rest
                // (`drag_to` clamps to the status-bar envelope, release runs
                // the edge snap and ends the drag). Fullscreen windows do not
                // move; the app's zoom control is the way out of fullscreen.
                //
                // GATED on the primary button still being DOWN: this control
                // arrives asynchronously (app dispatch → IPC), so a plain
                // CLICK on the chrome row could start a drag AFTER its own
                // release was already processed — the window then stuck to
                // the cursor with the button up, and the NEXT click's release
                // ran the edge snap wherever the pointer happened to be
                // (top edge = surprise fullscreen).
                let Some(idx) = own else { return Self::no_own_window() };
                let wid = crate::window_scene::WindowId::App(idx as u16);
                if !self.windows.is_fullscreen(wid) {
                    self.raise_window(wid);
                    if self.state.launcher_click_visible {
                        self.apps[idx].win.begin_drag(self.state.cursor_x, self.state.cursor_y);
                    }
                }
            }
            other => {
                let _ = debug_println(&alloc::format!(
                    "WINDOWD: control unknown kind={other} value={value}"
                ));
            }
        }
    }

    /// A `CONTROL_WIN_*` verb naming no window of its sender: refused, said — bounded by verb
    /// rate, and always a bug or an attack (an app names its own window, and owns it).
    fn no_own_window() {
        let _ = debug_println("WINDOWD: control win REJECT (no window of the sender)");
    }

    /// Switch the shell to the product matching a `PROFILE_*` wire tag
    /// (tablet ⇄ desktop). APPLY-ONLY (RFC-0083): settingsd owns
    /// `ui.shell.mode` — this runs on its watch events and never persists.
    /// No-op when the profile already matches (idempotent — the registration
    /// burst is the boot restore path).
    pub(crate) fn set_shell_profile_wire(&mut self, profile: u8) {
        use nexus_display_proto::client_surface as wire;
        let product = if profile == wire::PROFILE_TABLET {
            "tablet"
        } else {
            // The `default` product carries the desktop profile/shell.
            "default"
        };
        if self.shell_profile_wire() == profile {
            return;
        }
        let cfg = systemui::shell_config_for(product);
        self.apply_shell_config(cfg);
        // The work area changed with the profile (taskbar): tiled windows follow (TASK-0066).
        self.reflow_tiled();
    }

    /// Launch an installed app that windowd does not host directly (e.g. a real
    /// `.nxb` bundle app). The ability lifecycle broker (`abilitymgr`) owns spawn;
    /// windowd only requests it. For now this records the intent via a marker — the
    /// abilitymgr launch handoff lands with the per-app-surface compositor path
    /// (TASK-0065 P4b). Named app so the chain is observable end-to-end.
    /// Requests an app launch from the lifecycle broker (RFC-0065: SystemUI
    /// only REQUESTS; abilitymgr owns lifecycle + spawn). Wire:
    /// `[A,M,ver,OP_LAUNCH, app_len, app…, abil_len, abil…]`; the reply is
    /// drained bounded so the shared response queue never fills up.
    pub(super) fn launch_app(&mut self, app_id: &str) {
        // `t_us=`: the launch's first stage (TASK-0333 6a); the app-host's start and the
        // surface's first present carry the same clock.
        let t_us = nexus_abi::nsec().unwrap_or(0) / 1000;
        let _ = debug_println(&alloc::format!("windowd: launch request app={app_id} t_us={t_us}"));
        // Animated wait cursor until the fresh window's surface arrives
        // (`handle_surface_create` ends it; a failsafe deadline backs it up).
        self.begin_cursor_wait();
        #[cfg(nexus_env = "os")]
        {
            use nexus_ipc::Client as _;
            let Some(client) = self.abilitymgr() else {
                let _ = debug_println("windowd: FAIL launch route (abilitymgr)");
                return;
            };
            let app = app_id.as_bytes();
            const ABIL: &[u8] = b"main";
            let mut req = alloc::vec::Vec::with_capacity(6 + app.len() + ABIL.len());
            req.extend_from_slice(&[b'A', b'M', 1, 1]); // MAGIC, ver, OP_LAUNCH
            req.push(app.len() as u8);
            req.extend_from_slice(app);
            req.push(ABIL.len() as u8);
            req.extend_from_slice(ABIL);
            if client.send(&req, nexus_ipc::Wait::Blocking).is_err() {
                let _ = debug_println("windowd: FAIL launch send");
                self.end_cursor_wait();
                return;
            }
            // The reply arrives on abilitymgr's response endpoint — a waitset member of the
            // compositor loop (TASK-0324 P7-c): `drain_launch_replies` handles it. No poll.
        }
    }

    /// Drains abilitymgr's launch replies `[A,M,ver,OP_LAUNCH|0x80, status, inst:u32le, state]`
    /// (waitset wake). A refused launch ends the pointer's wait ring at once — the surface it
    /// waits for will never arrive — and so does a KEPT one (RFC-0112, TASK-0348 P12): the role
    /// already runs (`state` past `Created`), its surface comes with its rejoin and may have come
    /// before the ask; neither runs the ring out to its failsafe.
    #[cfg(nexus_env = "os")]
    pub(crate) fn drain_launch_replies(&mut self) {
        /// abilitymgr's `AbilityState::Created` on the wire: a fresh instance whose surface the
        /// ring waits for; any other state is an instance that runs already.
        const LAUNCH_STATE_CREATED: u8 = 0;
        let (mut denied, mut kept) = (0u32, 0u32);
        if let Some(client) = self.abilitymgr_client.as_ref() {
            let mut rsp = [0u8; 16];
            while let Ok(n) = client.recv_into(nexus_ipc::Wait::NonBlocking, &mut rsp) {
                if n < 5 || rsp[3] != 0x81 {
                    continue;
                }
                if rsp[4] != 0 {
                    denied += 1;
                } else if n >= 10 && rsp[9] != LAUNCH_STATE_CREATED {
                    kept += 1;
                }
            }
        }
        for _ in 0..denied {
            let _ = debug_println("windowd: launch denied");
            self.end_cursor_wait();
        }
        for _ in 0..kept {
            let _ = debug_println("windowd: wait ring ended (by=kept)");
            self.end_cursor_wait();
        }
    }

    /// The colour of `role` in the active theme, BGRA (TASK-0072 Phase 9; the typed tokens of
    /// RFC-0116).
    pub(super) fn theme_color(&self, role: nexus_theme_tokens::ColorToken) -> [u8; 4] {
        self.theme_mode.bgra(role)
    }

    /// Switch the active light/dark theme: swap the theme mode, re-render
    /// every themed surface (invalidating glass blur caches), full-frame damage,
    /// and emit the honest marker. No-op when already in `mode`. Wired to
    /// settingsd's `ui.theme.mode` apply hook + the settings panel toggle
    /// (Phase 10); callable now for the boot-time application.
    pub(super) fn set_theme_mode(&mut self, mode: crate::theme::ThemeMode) {
        if self.theme_mode == mode {
            return;
        }
        self.theme_mode = mode;
        // TASK-0353 P8: the pointer follows the theme (the black set on light, the white on dark).
        self.apply_cursor_theme();
        // Theme-matched wallpaper: swap the baked source (same decoded size,
        // LUTs stay valid); the full-frame damage below repaints the display
        // AND the retained plane from the new pixels.
        #[cfg(nexus_env = "os")]
        if systemui::wallpaper_source_is_jpeg() {
            let (data, rows) = systemui::wallpaper_rle_for(mode == crate::theme::ThemeMode::Dark);
            self.source_frame.pixels = data;
            self.source_frame.rows = Some(rows);
            // Plane 0 (the boot-written wallpaper SOURCE plane) is only
            // written once at boot — rewrite it from the swapped source, or
            // every consumer sampling plane 0 keeps the old theme's pixels.
            let _ = self.write_source_frame_to_vmo();
            // gpud's wallpaper GL texture is a one-shot reveal upload from
            // plane 0 — tell it the plane changed so the next present
            // re-uploads (fire-and-forget; the present that follows the
            // full-frame damage below picks it up in order).
            if self.ensure_gpud_client() {
                if let Some(client) = self.gpud_client.as_ref() {
                    let _ =
                        client.send(&[nexus_display_proto::OP_WALLPAPER_DIRTY], Wait::NonBlocking);
                }
            }
            // Full CPU repaint: mark every tile dirty (the GPU blit rect from
            // `queue_full_frame_damage` below alone skips the wallpaper bands).
            let screen =
                DamageRect { x: 0, y: 0, width: self.mode.width, height: self.mode.height };
            self.queue_dirty_rect(screen, Origin::unknown(Cause::Shell));
            // Fold-immune proof the swap ran (this decided a user-visible bug).
            let _ = nexus_abi::debug_write(match mode {
                crate::theme::ThemeMode::Dark => b"windowd: wallpaper swapped dark\n".as_slice(),
                crate::theme::ThemeMode::Light => b"windowd: wallpaper swapped light\n".as_slice(),
            });
        }
        // windowd's own themed pixels (the solid surface of a starting window)
        // read `self.theme_color()` from the next fill on; app/shell CONTENT
        // re-themes via the RFC-0083 presentation snapshot (reemit, no
        // remount) — pumped after the generation bump below.
        for slot in self.apps.iter_mut() {
            slot.win.blur_valid = false;
        }
        self.queue_full_frame_damage();
        // RFC-0083: the packed theme byte is part of the presentation
        // snapshot — every bound channel owes the new state.
        self.presentation_changed();
        let _ = debug_println(&alloc::format!("uitheme: switched (to={})", mode.as_str()));
    }
}
