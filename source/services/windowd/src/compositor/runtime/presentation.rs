// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: RFC-0083 presentation-snapshot distribution — windowd folds the
//! settings it subscribes to (theme, accent, shell profile, region, icon
//! style + folder colour) into ONE
//! versioned `OP_SURFACE_SETTINGS` frame and delivers it retained-latest-wins:
//! a NONBLOCK attempt per due channel per frame, retried until it lands or
//! the channel dies (`presentation_state.rs` holds the pure core + tests).
//! Also the `'S','T'` settings-event apply: watch events arrive ON windowd's
//! own server endpoint (registration cap-moves clones of its send half), so
//! a settings change WAKES an idle compositor — no side-channel polling.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: pure core in `presentation_state.rs`; wire path via the
//! QEMU ladder (`apphost: presentation gen=N applied`).
//! RFC: docs/rfcs/RFC-0083-settings-distribution-v2-single-authority-versioned-snapshots.md

#[cfg(nexus_env = "os")]
use super::client_send::ClientSend;
use super::*;
#[cfg(nexus_env = "os")]
use crate::client_surface::Delivery;
use crate::presentation_state::DESKTOP;
use nexus_display_proto::surface_settings;

impl DisplayServerRuntime {
    /// The presentation snapshot changed (theme/accent/profile/region) —
    /// every bound channel owes the new state at the next pump.
    pub(crate) fn presentation_changed(&mut self) {
        self.presentation.bump();
    }

    /// The current snapshot as a wire frame.
    fn presentation_frame(
        &self,
    ) -> Option<([u8; surface_settings::SURFACE_SETTINGS_FRAME_MAX], usize)> {
        surface_settings::encode_surface_settings(&surface_settings::SurfaceSettings {
            gen: self.presentation.gen(),
            theme: self.theme_wire_byte(),
            profile: self.shell_profile_wire(),
            hour_fmt: self.region.hour_fmt,
            locale: self.region.locale_str(),
            tz: self.region.tz_str(),
            keymap: self.region.keymap_str(),
            icons: self.icons,
        })
    }

    /// One delivery pass (frame loop, cheap): a single NONBLOCK attempt per
    /// DUE channel. Never blocks the compositor; a refused send stays due and
    /// retries next frame. The desktop channel is deduped against its own
    /// `event_channels` alias (it is bound in both tables) so it never
    /// receives the snapshot twice per generation.
    #[allow(unused_variables)]
    pub(crate) fn pump_presentation(&mut self) {
        // RFC-0086 rides the same retained-delivery pass (owed → retry).
        self.pump_window_feed();
        // RFC-0094: the clipboard authority's focus truth, deduped the same way.
        self.push_clipboard_focus();
        #[cfg(nexus_env = "os")]
        {
            let desktop_slot = self.desktop_channel;
            let mut due_any = desktop_slot.is_some() && self.presentation.due(DESKTOP);
            for i in 0..self.event_channels.len() {
                due_any |= self.presentation.due(i);
            }
            if !due_any {
                return;
            }
            let Some((frame, n)) = self.presentation_frame() else { return };
            for i in 0..self.event_channels.len() {
                let slot = self.event_channels[i].1;
                if Some(slot) == desktop_slot {
                    // Desktop alias: delivered via the DESKTOP index below.
                    continue;
                }
                if self.presentation.due(i) {
                    // State (ADR-0075): a busy client gets the newest snapshot once it drains.
                    let outcome = self.client_send(slot, &frame[..n], Delivery::Latest);
                    self.presentation.note_send(i, outcome.accepted());
                    // TASK-0333 6a: a dead app's channel answers by name; its window closes.
                    if outcome == ClientSend::Dead {
                        if let Some(idx) = self.app_slot_of_channel(slot) {
                            self.note_app_channel_dead(idx);
                        }
                    }
                }
            }
            if let Some(slot) = desktop_slot {
                if self.presentation.due(DESKTOP) {
                    let ok = self.client_send(slot, &frame[..n], Delivery::Latest).accepted();
                    self.presentation.note_send(DESKTOP, ok);
                }
            }
        }
    }

    /// Applies one settingsd `OP_EVENT` frame (`'S','T'` magic — discriminated
    /// in `dispatch_client_frame` before the `'I','N'` op switch, the imed
    /// `'I','E'` precedent). Idempotent by construction: every apply compares
    /// before acting, so the registration burst, a resync heal and a live
    /// change all take the same path. Trust note: any server-endpoint client
    /// could craft this magic — the same presentation-only blast radius and
    /// the same recorded sender-identity follow-up as `OP_SURFACE_CONTROL`.
    #[allow(unused_variables)]
    pub(crate) fn handle_settings_event(&mut self, frame: &[u8]) {
        #[cfg(nexus_env = "os")]
        {
            let Some((_flags, key, value)) = nexus_wire::settingsd::decode_event(frame) else {
                return;
            };
            match key {
                "ui.theme.mode" => {
                    // set_theme_mode is a no-op when already current; it does
                    // the wallpaper swap + full damage + gen bump. Unknown
                    // values keep the current mode (settingsd validated it,
                    // so this only guards a hand-crafted frame).
                    if let Some(mode) = crate::theme::ThemeMode::from_str(value) {
                        self.set_theme_mode(mode);
                    }
                }
                "ui.theme.accent" => {
                    // theme-tokens' table is the one accent truth; an unknown name keeps the
                    // current accent (settingsd validated it — only a hand-crafted frame).
                    let idx = nexus_theme_tokens::accent_index(value).unwrap_or(self.theme_accent);
                    if idx != self.theme_accent {
                        self.theme_accent = idx;
                        self.presentation_changed();
                        let _ =
                            debug_println(&alloc::format!("uitheme: accent switched (to={idx})"));
                    }
                }
                // TASK-0337: solid materials are a theme variant — every surface re-resolves
                // (the snapshot's theme byte), every window body loses its blur.
                "ui.material" => {
                    let solid = value == "solid";
                    if solid != self.solid_materials {
                        self.solid_materials = solid;
                        self.presentation_changed();
                        self.queue_full_frame_damage();
                    }
                }
                // RFC-0083 amendment 2026-12-20: the icon style and folder colour ride the
                // snapshot's `icons` byte as indices; windowd draws no app icon, it only forwards.
                // An unknown name keeps the current index (settingsd validated it).
                "ui.icon.style" | "ui.folder.color" => {
                    use nexus_display_proto::client_surface::{pack_icons, unpack_icons};
                    let (style, folder) = unpack_icons(self.icons);
                    let icons = if key == "ui.icon.style" {
                        pack_icons(
                            nexus_theme_tokens::icon_style_index(value).unwrap_or(style),
                            folder,
                        )
                    } else {
                        pack_icons(
                            style,
                            nexus_theme_tokens::folder_color_index(value).unwrap_or(folder),
                        )
                    };
                    if icons != self.icons {
                        self.icons = icons;
                        self.presentation_changed();
                    }
                }
                // TASK-0066 tiling settings — apply-only, settingsd validated them.
                "ui.tile.edges" => self.tile_edges = value == "on",
                "ui.tile.chords" => self.tile_chords = value == "on",
                "ui.tile.margin" => {
                    let margin = match value {
                        "8" => 8,
                        "16" => 16,
                        _ => 0,
                    };
                    if margin != self.tile_margin {
                        self.tile_margin = margin;
                        self.reflow_tiled();
                    }
                }
                "ui.shell.mode" => {
                    use nexus_display_proto::client_surface as wire;
                    let profile = if value == "desktop" {
                        wire::PROFILE_DESKTOP
                    } else {
                        wire::PROFILE_TABLET
                    };
                    // Apply-only (settingsd is the authority; never re-persist
                    // what it just told us). No-op when already current.
                    self.set_shell_profile_wire(profile);
                }
                _ => {
                    // Region keys (time./ui.locale/input.keymap) + anything
                    // future under the subscribed prefixes RegionState ignores.
                    if self.region.apply(key, value) {
                        self.presentation_changed();
                    }
                }
            }
        }
    }
}

/// The accent windowd boots with: settingsd's default (`DEFAULT_ACCENT`, teal) until its first
/// push names the user's pick. The boot `icons` byte is 0 — the first icon style and folder
/// colour, settingsd's defaults too.
pub(super) fn boot_accent() -> u8 {
    nexus_theme_tokens::accent_index(nexus_theme_tokens::DEFAULT_ACCENT).unwrap_or(0)
}
