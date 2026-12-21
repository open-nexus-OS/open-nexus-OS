// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The read-only device environment fixture (docs/dev/dsl/
//! profiles.md) — host-injectable per golden variant, host-side presets +
//! the runtime-varying region axes (locale/keymap, RFC-0075 Phase 8b).
//! Field ids index `nexus-dsl-core::registry::DEVICE_FIELDS` (moved out of
//! `lib.rs`, structure gate).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: exercised by every golden/conformance mount.

use alloc::string::String;

use crate::{DeviceEnv, Value};

/// Fixture environment: the full read-only device contract
/// (docs/dev/dsl/profiles.md), host-injectable per golden variant. Field ids
/// index `nexus-dsl-core::registry::DEVICE_FIELDS`:
/// 0 profile, 1 posture, 2 orientation, 3 shellMode, 4 sizeClass,
/// 5 dpiClass, 6 input, 7 locale, 8 keymap, 9 theme, 10 tilePreview, 11 dragX, 12 dragY,
/// 13 dragStartX, 14 dragStartY, 15 pictureWidth, 16 pictureHeight, 17 pictureActual,
/// 18 pageIndex, 19 pageCount, 20 pressCtrl, 21 accent, 22 iconStyle, 23 folderColor, 24 material.
pub struct FixtureEnv {
    pub profile: &'static str,
    pub posture: &'static str,
    pub orientation: &'static str,
    pub shell_mode: &'static str,
    pub size_class: &'static str,
    pub dpi_class: &'static str,
    /// Input capability names present on this device (`touch`, `mouse`, …).
    pub input: &'static [&'static str],
    /// The active locale tag (`de-DE`, …; RFC-0077) — runtime-varying,
    /// hosts fill it from the region push. Empty until pushed.
    pub locale: String,
    /// The active keymap layout tag (`us`/`de`/`jp`/…; RFC-0075 Phase 8b).
    pub keymap: String,
    /// The active theme mode (`dark`|`light`) — runtime-varying, hosts fill it
    /// from the presentation push alongside the token set they resolve.
    ///
    /// A page can already be re-themed WITHOUT reading this (the tokens do the
    /// work). It exists for the controls that must show the mode they will
    /// switch AWAY from — a single appearance toggle carrying a moon in dark
    /// and a sun in light, instead of two buttons because the tree was blind.
    /// Defaults to `dark`, matching settingsd's `ui.theme.mode` default.
    pub theme: &'static str,
    /// The tile zone a window drag would take if released now (TASK-0066; "" = none) — the
    /// desktop shell's preview axis, pushed by windowd to the desktop surface only.
    pub tile_preview: &'static str,
    /// The drag gesture (RFC-0095): the pointer `(x, y)` and the press `(x, y)` in surface
    /// pixels — the host fills them while a drag runs, zero otherwise.
    pub drag: (i32, i32, i32, i32),
    /// The picture whose `Load`/`Change` is being dispatched (RFC-0123 §5): its width and
    /// height in pixels and the zoom at which a pixel of it is a pixel of the screen — the
    /// host fills them for that dispatch, zero otherwise.
    pub picture: (i32, i32, i32),
    /// The paged track whose `PageChange` is being dispatched: the page it rests on (from 0) and
    /// how many pages its content fills — the host fills them for that dispatch, zero otherwise.
    pub page: (i32, i32),
    /// The press whose `Tap` or `LongPress` is being dispatched held Ctrl (RFC-0133) — the host
    /// fills it for that dispatch, false otherwise.
    pub press_ctrl: bool,
    /// The appearance (RFC-0083 amendment 2026-12-20), from the presentation push: the accent's
    /// palette name (`blue` = the built-in), the app-icon style, the folder colour and the
    /// material (`glass`|`solid`). Defaults = settingsd's: teal, default, teal, glass.
    pub accent: &'static str,
    pub icon_style: &'static str,
    pub folder_color: &'static str,
    pub material: &'static str,
}

impl Default for FixtureEnv {
    fn default() -> Self {
        Self::desktop()
    }
}

impl FixtureEnv {
    #[must_use]
    pub fn desktop() -> Self {
        Self {
            profile: "desktop",
            posture: "",
            orientation: "landscape",
            shell_mode: "desktop",
            size_class: "wide",
            dpi_class: "normal",
            input: &["mouse", "kbd", "touch"],
            locale: String::new(),
            keymap: String::new(),
            theme: "dark",
            tile_preview: "",
            drag: (0, 0, 0, 0),
            picture: (0, 0, 0),
            page: (0, 0),
            press_ctrl: false,
            accent: "teal",
            icon_style: "default",
            folder_color: "teal",
            material: "glass",
        }
    }

    #[must_use]
    pub fn phone(orientation: &'static str) -> Self {
        Self {
            profile: "phone",
            posture: "",
            orientation,
            shell_mode: "phone",
            size_class: "compact",
            dpi_class: "high",
            input: &["touch"],
            locale: String::new(),
            keymap: String::new(),
            theme: "dark",
            tile_preview: "",
            drag: (0, 0, 0, 0),
            picture: (0, 0, 0),
            page: (0, 0),
            press_ctrl: false,
            accent: "teal",
            icon_style: "default",
            folder_color: "teal",
            material: "glass",
        }
    }

    #[must_use]
    pub fn tablet(orientation: &'static str) -> Self {
        Self {
            profile: "tablet",
            posture: "",
            orientation,
            shell_mode: "tablet",
            // The touch width classes (design artifacts: launcher): landscape
            // (≥1024) = wide, portrait = regular. Hosts override from the
            // REAL surface width; this preset mirrors that mapping.
            size_class: if matches!(orientation, "landscape") { "wide" } else { "regular" },
            dpi_class: "high",
            input: &["touch", "kbd"],
            locale: String::new(),
            keymap: String::new(),
            theme: "dark",
            tile_preview: "",
            drag: (0, 0, 0, 0),
            picture: (0, 0, 0),
            page: (0, 0),
            press_ctrl: false,
            accent: "teal",
            icon_style: "default",
            folder_color: "teal",
            material: "glass",
        }
    }

    /// A convertible in an explicit shell mode (`desktop` or `tablet`).
    #[must_use]
    pub fn convertible(shell_mode: &'static str) -> Self {
        Self {
            profile: "convertible",
            posture: "",
            orientation: "landscape",
            shell_mode,
            size_class: "regular",
            dpi_class: "normal",
            input: &["touch", "mouse", "kbd"],
            locale: String::new(),
            keymap: String::new(),
            theme: "dark",
            tile_preview: "",
            drag: (0, 0, 0, 0),
            picture: (0, 0, 0),
            page: (0, 0),
            press_ctrl: false,
            accent: "teal",
            icon_style: "default",
            folder_color: "teal",
            material: "glass",
        }
    }
}

impl DeviceEnv for FixtureEnv {
    fn get(&self, field_id: u32) -> Value {
        match field_id {
            0 => Value::Str(String::from(self.profile)),
            1 => Value::Str(String::from(self.posture)),
            2 => Value::Str(String::from(self.orientation)),
            3 => Value::Str(String::from(self.shell_mode)),
            4 => Value::Str(String::from(self.size_class)),
            5 => Value::Str(String::from(self.dpi_class)),
            6 => {
                Value::List(self.input.iter().map(|name| Value::Str(String::from(*name))).collect())
            }
            7 => Value::Str(self.locale.clone()),
            8 => Value::Str(self.keymap.clone()),
            9 => Value::Str(String::from(self.theme)),
            10 => Value::Str(String::from(self.tile_preview)),
            11 => Value::Int(i64::from(self.drag.0)),
            12 => Value::Int(i64::from(self.drag.1)),
            13 => Value::Int(i64::from(self.drag.2)),
            14 => Value::Int(i64::from(self.drag.3)),
            15 => Value::Int(i64::from(self.picture.0)),
            16 => Value::Int(i64::from(self.picture.1)),
            17 => Value::Int(i64::from(self.picture.2)),
            18 => Value::Int(i64::from(self.page.0)),
            19 => Value::Int(i64::from(self.page.1)),
            20 => Value::Int(i64::from(self.press_ctrl)),
            21 => Value::Str(String::from(self.accent)),
            22 => Value::Str(String::from(self.icon_style)),
            23 => Value::Str(String::from(self.folder_color)),
            24 => Value::Str(String::from(self.material)),
            _ => Value::Str(String::new()),
        }
    }
}
