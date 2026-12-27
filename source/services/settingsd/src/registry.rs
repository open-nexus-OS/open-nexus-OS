// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The typed settings registry (TASK-0072 Phase 8, TASK-0225
//! vocabulary): every key is REGISTERED with a default and a validator;
//! `set` is validate-then-store (never a partial write), and the whole store
//! serializes to/from a line-based prefs blob for statefsd persistence
//! (`state:/prefs/device.nxs`). Pure and host-tested — the service loop and
//! the statefsd client wrap this core.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable

use alloc::string::String;
use alloc::vec::Vec;

/// Why a `set` was refused (maps 1:1 onto the wire status codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetError {
    /// The key is not in the registry.
    UnknownKey,
    /// The value failed the key's validator.
    InvalidValue,
}

/// One registered key: its dotted name, boot default, validator — and, for a key whose change
/// is more than a preference, the capability its writer must hold (RFC-0078 amendment
/// 2026-12-17; `gate.rs` decides, policyd is asked).
struct KeySpec {
    key: &'static str,
    default: &'static str,
    validate: fn(&str) -> bool,
    write_cap: Option<&'static str>,
}

fn is_theme_mode(v: &str) -> bool {
    matches!(v, "dark" | "light")
}

fn is_theme_accent(v: &str) -> bool {
    // The curated accent palette (`nexus-theme-tokens::ACCENT_PALETTE`) +
    // "default" (the theme's built-in accent, whose blue the settings handoff
    // calls "Nexus Blau"). Kept as a literal list — this crate is
    // windowd-independent and the palette is append-only.
    matches!(
        v,
        "default"
            | "blue"
            | "violet"
            | "pink"
            | "red"
            | "orange"
            | "green"
            | "teal"
            | "amber"
            | "graphite"
            | "crimson"
    )
}

fn is_font_family(v: &str) -> bool {
    // One vendored face today; the key shape is what ships (live switching is
    // a follow-up — the validator grows with the font registry).
    v == "inter"
}

fn is_shell_mode(v: &str) -> bool {
    v == "tablet" || v == "desktop"
}

fn is_locale(v: &str) -> bool {
    // BCP-47-ish primary tag: 2-8 ASCII letters, optional -REGION. Prepared
    // key (registered, no consumer yet).
    let mut parts = v.split('-');
    let primary = parts.next().unwrap_or("");
    (2..=8).contains(&primary.len())
        && primary.chars().all(|c| c.is_ascii_lowercase())
        && parts.all(|p| (2..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_uppercase()))
}

fn is_country(v: &str) -> bool {
    // ISO-3166-ish alpha-2: exactly two ASCII uppercase letters.
    v.len() == 2 && v.chars().all(|c| c.is_ascii_uppercase())
}

fn is_keymap(v: &str) -> bool {
    // = `keymaps::LayoutId` names (kept literal: this crate stays
    // keymaps-independent; the layout enum is append-only).
    matches!(v, "us" | "de" | "jp" | "kr" | "zh")
}

/// Curated zone list (RFC-0078): MUST mirror `tz-lite`'s zone table once it
/// lands (RFC-0076) — a pin test there keeps the two in sync.
pub const TIME_ZONES: &[&str] = &[
    "UTC",
    "Europe/Berlin",
    "Europe/London",
    "America/New_York",
    "America/Los_Angeles",
    "Asia/Tokyo",
    "Asia/Shanghai",
    "Asia/Seoul",
    "Australia/Sydney",
];

fn is_time_zone(v: &str) -> bool {
    TIME_ZONES.contains(&v)
}

fn is_time_format(v: &str) -> bool {
    matches!(v, "24h" | "12h")
}

/// `time.server` (RFC-0131): empty (the lease's server, else the built-in default), or one
/// address or name with an optional port — the parser time-syncd reads the key with.
fn is_time_server(v: &str) -> bool {
    time_sync::server::parse(v).is_ok()
}

/// `ime.personalization` (TASK-0204): `on`/`off` are the persisted toggle
/// states; `forget` is a one-shot command — imed clears its learned store,
/// re-enables, and writes the key back to `on` (so it never rests at `forget`).
fn is_personalization(v: &str) -> bool {
    matches!(v, "on" | "off" | "forget")
}

/// The registered key table (the SSOT of what exists). Adding a setting =
/// adding a row here; unknown keys are refused on every path.
/// NON-SECRET CHARTER (RFC-0078): nothing sensitive may be added without a
/// policyd write gate.
const SPECS: &[KeySpec] = &[
    KeySpec { key: "ui.theme.mode", default: "dark", validate: is_theme_mode, write_cap: None },
    KeySpec {
        key: "ui.theme.accent",
        // Teal (operator 2026-12-20) — `nexus-theme-tokens::DEFAULT_ACCENT`, pinned by a test
        // (this crate keeps the palette as a literal, see `is_theme_accent`).
        default: "teal",
        validate: is_theme_accent,
        write_cap: None,
    },
    KeySpec { key: "ui.shell.mode", default: "tablet", validate: is_shell_mode, write_cap: None },
    KeySpec { key: "ui.font.family", default: "inter", validate: is_font_family, write_cap: None },
    KeySpec { key: "ui.locale", default: "de-DE", validate: is_locale, write_cap: None },
    // RFC-0078 General-management keys (TASK-0298).
    KeySpec { key: "region.country", default: "DE", validate: is_country, write_cap: None },
    KeySpec { key: "input.keymap", default: "de", validate: is_keymap, write_cap: None },
    KeySpec { key: "time.zone", default: "Europe/Berlin", validate: is_time_zone, write_cap: None },
    KeySpec { key: "time.format", default: "24h", validate: is_time_format, write_cap: None },
    // RFC-0131 (TASK-0299): the time server; empty = the lease's, else the default.
    KeySpec { key: "time.server", default: "", validate: is_time_server, write_cap: None },
    KeySpec {
        key: "ime.personalization",
        default: "on",
        validate: is_personalization,
        write_cap: None,
    },
    // TASK-0066 window tiling (Settings → Personalisierung → Fenster); windowd applies them.
    KeySpec { key: "ui.tile.edges", default: "on", validate: is_on_off, write_cap: None },
    KeySpec { key: "ui.tile.margin", default: "0", validate: is_tile_margin, write_cap: None },
    KeySpec { key: "ui.tile.chords", default: "on", validate: is_on_off, write_cap: None },
    // TASK-0337 materials (Settings → Personalisierung → Darstellung, "Transparenz
    // reduzieren"): `solid` paints every material at its tint's full opacity, blurs nothing.
    KeySpec { key: "ui.material", default: "glass", validate: is_material, write_cap: None },
    // Settings → Personalisierung → Erscheinungsbild (RFC-0083 amendment 2026-12-20): windowd
    // forwards both as indices in the presentation snapshot's `icons` byte.
    KeySpec { key: "ui.icon.style", default: "default", validate: is_icon_style, write_cap: None },
    KeySpec { key: "ui.folder.color", default: "teal", validate: is_folder_color, write_cap: None },
    // TASK-0139 (RFC-0105 amendment 2026-12-17): the wired interface's switch. The stack
    // follows it by a watch and sends no frame while it is off; writing it needs
    // `net.configure`.
    KeySpec {
        key: "net.ethernet",
        default: "on",
        validate: is_on_off,
        write_cap: Some("net.configure"),
    },
    // TASK-0249 P3 (RFC-0136): the radio interface's switch, followed by the stack and by the
    // WiFi driver; the network the user wants; and a count that moves with the known networks'
    // records (`nets.rs`). No value here carries a network's name.
    KeySpec {
        key: "net.wlan",
        default: "on",
        validate: is_on_off,
        write_cap: Some("net.configure"),
    },
    KeySpec {
        key: KEY_WLAN_JOIN,
        default: "auto",
        validate: is_wlan_join,
        write_cap: Some("net.configure"),
    },
    KeySpec {
        key: KEY_WLAN_NETWORKS,
        default: "0",
        validate: is_settingsds_own,
        write_cap: Some("net.configure"),
    },
];

pub use nexus_wire::settingsd::networks::{
    KEY_JOIN as KEY_WLAN_JOIN, KEY_NETWORKS as KEY_WLAN_NETWORKS,
};

fn is_wlan_join(v: &str) -> bool {
    let id = |id: u8| usize::from(id) < nexus_wlan::control::KNOWN_MAX;
    // One spelling per id: a second one would be a change that is none.
    v == "auto" || (v.parse().is_ok_and(id) && (v == "0" || !v.starts_with(['0', '+'])))
}

/// A key settingsd writes itself: no value of a client's is valid, and none is loaded or kept.
fn is_settingsds_own(_: &str) -> bool {
    false
}

/// `ui.icon.style`: the app-icon styles (`nexus-theme-tokens::ICON_STYLES`, append-only), kept
/// as a literal like the accent palette and pinned by a test.
fn is_icon_style(v: &str) -> bool {
    matches!(v, "default" | "dark" | "clear" | "tinted")
}

/// `ui.folder.color`: the folder colours (`nexus-theme-tokens::FOLDER_COLORS`, append-only),
/// kept as a literal and pinned by a test.
fn is_folder_color(v: &str) -> bool {
    matches!(v, "teal" | "accent" | "violet" | "amber" | "rose" | "graphite")
}

/// `ui.material`: glass (translucent, blurred) or solid (reduce transparency).
fn is_material(v: &str) -> bool {
    matches!(v, "glass" | "solid")
}

fn is_on_off(v: &str) -> bool {
    matches!(v, "on" | "off")
}

/// `ui.tile.margin`: the px gap around a tiled window — the three steps the settings offer.
fn is_tile_margin(v: &str) -> bool {
    matches!(v, "0" | "8" | "16")
}

/// The typed registry: current values per registered key (default until set).
pub struct SettingsRegistry {
    /// `values[i]` overrides `SPECS[i].default` when `Some`.
    values: Vec<Option<String>>,
}

impl SettingsRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self { values: SPECS.iter().map(|_| None).collect() }
    }

    fn index(key: &str) -> Option<usize> {
        SPECS.iter().position(|s| s.key == key)
    }

    /// Current value of `key` (its default until set), `None` for unknown keys.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        let i = Self::index(key)?;
        Some(self.values[i].as_deref().unwrap_or(SPECS[i].default))
    }

    /// Validate-then-store. On success returns whether the value CHANGED (the
    /// caller persists + runs the apply hook only on real changes).
    pub fn set(&mut self, key: &str, value: &str) -> Result<bool, SetError> {
        let i = Self::index(key).ok_or(SetError::UnknownKey)?;
        if !(SPECS[i].validate)(value) {
            return Err(SetError::InvalidValue);
        }
        let current = self.values[i].as_deref().unwrap_or(SPECS[i].default);
        if current == value {
            return Ok(false);
        }
        self.values[i] = Some(value.into());
        Ok(true)
    }

    /// Counts one of settingsd's own keys up (`is_settingsds_own`): its watchers read what it
    /// stands for again. It starts anew with the service, like every watch of it.
    pub fn count_up(&mut self, key: &str) -> Option<&str> {
        let i = Self::index(key)?;
        let next = self.get(key)?.parse::<u32>().ok()?.wrapping_add(1);
        self.values[i] = Some(alloc::format!("{next}"));
        self.values[i].as_deref()
    }

    /// Serialize every NON-DEFAULT value as `key=value` lines — the persisted
    /// prefs blob (defaults are code, only overrides are state).
    #[must_use]
    pub fn to_prefs_blob(&self) -> String {
        let mut out = String::new();
        for (i, spec) in SPECS.iter().enumerate() {
            if let Some(v) = self.values[i].as_ref().filter(|v| (spec.validate)(v)) {
                out.push_str(spec.key);
                out.push('=');
                out.push_str(v);
                out.push('\n');
            }
        }
        out
    }

    /// Load overrides from a persisted prefs blob. Unknown keys and invalid
    /// values are SKIPPED (forward/backward compatible — a stale journal can
    /// never brick the registry); returns how many overrides were applied.
    pub fn load_prefs_blob(&mut self, blob: &str) -> usize {
        let mut applied = 0;
        for line in blob.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            if matches!(self.set(key.trim(), value.trim()), Ok(true)) {
                applied += 1;
            }
        }
        applied
    }

    /// The capability a sender must hold to SET `key`; `None` for an ungated or unknown key.
    #[must_use]
    pub fn write_cap(key: &str) -> Option<&'static str> {
        SPECS[Self::index(key)?].write_cap
    }

    /// Every registered key (for LIST-style consumers and tests).
    pub fn keys() -> impl Iterator<Item = &'static str> {
        SPECS.iter().map(|s| s.key)
    }
}

impl Default for SettingsRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC-0112: a registration's burst — one event per matching key — fits the push channel
    /// whole, whatever the subscriber is doing (a restarted compositor registers before it
    /// drains): every key the registry holds is within the channel's depth.
    #[test]
    fn a_full_burst_fits_the_push_channel() {
        let keys = SettingsRegistry::keys().count();
        assert!(keys <= nexus_wire::settingsd::WATCH_CHANNEL_DEPTH, "{keys} keys");
    }

    #[test]
    fn a_wanted_network_has_one_spelling() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.get(KEY_WLAN_JOIN), Some("auto"));
        assert_eq!(r.set(KEY_WLAN_JOIN, "0"), Ok(true));
        assert_eq!(r.set(KEY_WLAN_JOIN, "31"), Ok(true));
        for bad in ["32", "01", "+1", "-1", "", "300", "on"] {
            assert_eq!(r.set(KEY_WLAN_JOIN, bad), Err(SetError::InvalidValue), "{bad:?}");
        }
    }

    #[test]
    fn test_reject_a_client_that_writes_settingsds_own_count() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.count_up(KEY_WLAN_NETWORKS), Some("1"));
        assert_eq!(r.set(KEY_WLAN_NETWORKS, "9"), Err(SetError::InvalidValue));
        assert_eq!(r.get(KEY_WLAN_NETWORKS), Some("1"));
        assert_eq!(r.to_prefs_blob(), "", "it is no preference");
        assert_eq!(r.load_prefs_blob("net.wlan.networks=5\n"), 0);
    }

    #[test]
    fn defaults_are_served_until_set() {
        let r = SettingsRegistry::new();
        assert_eq!(r.get("ui.theme.mode"), Some("dark"));
        assert_eq!(r.get("ui.font.family"), Some("inter"));
        assert_eq!(r.get("nope"), None);
    }

    #[test]
    fn test_reject_a_material_beyond_glass_and_solid() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.get("ui.material"), Some("glass"));
        assert_eq!(r.set("ui.material", "solid"), Ok(true));
        assert_eq!(r.set("ui.material", "frosted"), Err(SetError::InvalidValue));
        assert_eq!(r.get("ui.material"), Some("solid"));
    }

    #[test]
    fn set_validates_and_reports_change() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.set("ui.theme.mode", "light"), Ok(true));
        assert_eq!(r.get("ui.theme.mode"), Some("light"));
        assert_eq!(r.set("ui.theme.mode", "light"), Ok(false), "no-op set");
        assert_eq!(r.set("ui.theme.mode", "purple"), Err(SetError::InvalidValue));
        assert_eq!(r.set("ui.mystery", "x"), Err(SetError::UnknownKey));
        // Failed sets never mutate.
        assert_eq!(r.get("ui.theme.mode"), Some("light"));
    }

    #[test]
    fn prefs_blob_roundtrips_only_overrides() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.to_prefs_blob(), "", "defaults persist nothing");
        r.set("ui.theme.mode", "light").unwrap();
        let blob = r.to_prefs_blob();
        assert_eq!(blob, "ui.theme.mode=light\n");
        let mut fresh = SettingsRegistry::new();
        assert_eq!(fresh.load_prefs_blob(&blob), 1);
        assert_eq!(fresh.get("ui.theme.mode"), Some("light"));
    }

    #[test]
    fn stale_journal_lines_never_brick_the_registry() {
        let mut r = SettingsRegistry::new();
        let n =
            r.load_prefs_blob("garbage\nui.gone=1\nui.theme.mode=purple\nui.theme.mode=light\n");
        assert_eq!(n, 1, "only the valid override applies");
        assert_eq!(r.get("ui.theme.mode"), Some("light"));
    }

    #[test]
    fn locale_validator_accepts_common_tags() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.set("ui.locale", "en-US"), Ok(true));
        assert_eq!(r.set("ui.locale", "de"), Ok(true));
        assert_eq!(r.set("ui.locale", "EN_us"), Err(SetError::InvalidValue));
    }

    #[test]
    fn general_management_keys_defaults_and_validators() {
        let mut r = SettingsRegistry::new();
        // Defaults (RFC-0078 schema).
        assert_eq!(r.get("region.country"), Some("DE"));
        assert_eq!(r.get("input.keymap"), Some("de"));
        assert_eq!(r.get("time.zone"), Some("Europe/Berlin"));
        assert_eq!(r.get("time.format"), Some("24h"));
        assert_eq!(r.get("ime.personalization"), Some("on"));
        // Valid transitions.
        assert_eq!(r.set("region.country", "US"), Ok(true));
        assert_eq!(r.set("input.keymap", "us"), Ok(true));
        assert_eq!(r.set("time.zone", "Asia/Tokyo"), Ok(true));
        assert_eq!(r.set("time.format", "12h"), Ok(true));
        assert_eq!(r.get("time.server"), Some(""));
        assert_eq!(r.set("time.server", "10.0.2.2:12300"), Ok(true));
        assert_eq!(r.set("time.server", ""), Ok(true));
        assert_eq!(r.set("ime.personalization", "off"), Ok(true));
    }

    #[test]
    fn time_zone_validator_pins_the_tz_lite_table() {
        // RFC-0076: tz-lite's zone table is the SSOT; this const mirror must
        // never drift (a zone settable here but unknown to tz-lite would
        // break the clock fail-closed).
        let names: std::vec::Vec<&str> = tz_lite::ZONES.iter().map(|z| z.name).collect();
        assert_eq!(TIME_ZONES, names.as_slice());
    }

    #[test]
    fn theme_accent_validator_pins_the_curated_palette() {
        // `is_theme_accent` mirrors `nexus-theme-tokens::ACCENT_PALETTE` as a
        // literal (this crate stays windowd-independent). A palette entry that
        // this validator refuses would be a swatch the user can tap and
        // nothing happens — so the mirror is asserted, not assumed.
        let mut r = SettingsRegistry::new();
        for (name, _, _) in nexus_theme_tokens::ACCENT_PALETTE {
            assert_eq!(r.set("ui.theme.accent", name), Ok(true), "palette entry {name} refused");
        }
        // Index 0 (the theme's built-in accent) is not in the palette table.
        assert_eq!(r.set("ui.theme.accent", "default"), Ok(true));
    }

    /// `is_icon_style` / `is_folder_color` mirror theme-tokens' tables exactly: every entry is
    /// accepted, and nothing beyond them (a swatch the user taps that nothing draws, or a name
    /// windowd cannot index, is a drift).
    #[test]
    fn icon_style_validator_pins_the_icon_styles() {
        for name in nexus_theme_tokens::ICON_STYLES {
            assert!(is_icon_style(name), "icon style {name} refused");
        }
        let accepted = ["default", "dark", "clear", "tinted"];
        assert_eq!(nexus_theme_tokens::ICON_STYLES, accepted.as_slice());
    }

    #[test]
    fn folder_color_validator_pins_the_folder_colors() {
        for (name, _) in nexus_theme_tokens::FOLDER_COLORS {
            assert!(is_folder_color(name), "folder colour {name} refused");
        }
        let names: std::vec::Vec<&str> =
            nexus_theme_tokens::FOLDER_COLORS.iter().map(|(n, _)| *n).collect();
        let accepted = ["teal", "accent", "violet", "amber", "rose", "graphite"];
        assert_eq!(names, accepted);
    }

    /// A fresh system shows the designed icons and teal folders — index 0 of both tables, the
    /// values windowd boots with before settingsd's first push.
    #[test]
    fn icon_style_and_folder_color_defaults() {
        let r = SettingsRegistry::new();
        assert_eq!(r.get("ui.icon.style"), Some(nexus_theme_tokens::ICON_STYLES[0]));
        assert_eq!(r.get("ui.folder.color"), Some(nexus_theme_tokens::FOLDER_COLORS[0].0));
    }

    #[test]
    fn test_reject_unknown_icon_style_and_folder_color() {
        let mut r = SettingsRegistry::new();
        for bad in ["", "Default", "glass", "light", "0", "default "] {
            assert_eq!(r.set("ui.icon.style", bad), Err(SetError::InvalidValue), "{bad:?}");
        }
        for bad in ["", "blue", "Teal", "#14b8a6", "2", "crimson"] {
            assert_eq!(r.set("ui.folder.color", bad), Err(SetError::InvalidValue), "{bad:?}");
        }
        assert_eq!(r.get("ui.icon.style"), Some("default"));
        assert_eq!(r.get("ui.folder.color"), Some("teal"));
    }

    /// A fresh system starts teal — the palette's `DEFAULT_ACCENT`, which windowd also boots with.
    #[test]
    fn the_default_accent_is_the_palette_default() {
        let r = SettingsRegistry::new();
        assert_eq!(r.get("ui.theme.accent"), Some(nexus_theme_tokens::DEFAULT_ACCENT));
    }

    #[test]
    fn test_reject_unknown_theme_accent() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.set("ui.theme.accent", "chartreuse"), Err(SetError::InvalidValue));
        assert_eq!(r.set("ui.theme.accent", "#3b82f6"), Err(SetError::InvalidValue));
        assert_eq!(r.set("ui.theme.accent", ""), Err(SetError::InvalidValue));
        assert_eq!(
            r.get("ui.theme.accent"),
            Some(nexus_theme_tokens::DEFAULT_ACCENT),
            "failed sets never mutate"
        );
    }

    #[test]
    fn test_reject_general_management_invalid_values() {
        let mut r = SettingsRegistry::new();
        assert_eq!(r.set("region.country", "Deu"), Err(SetError::InvalidValue));
        assert_eq!(r.set("region.country", "de"), Err(SetError::InvalidValue));
        assert_eq!(r.set("input.keymap", "neo"), Err(SetError::InvalidValue));
        assert_eq!(r.set("time.zone", "Mars/Olympus"), Err(SetError::InvalidValue));
        assert_eq!(r.set("time.format", "13h"), Err(SetError::InvalidValue));
        assert_eq!(r.set("time.server", "10.0.2.2:0"), Err(SetError::InvalidValue));
        assert_eq!(r.set("time.server", "-bad.test"), Err(SetError::InvalidValue));
        assert_eq!(r.set("ime.personalization", "maybe"), Err(SetError::InvalidValue));
        // Failed sets never mutate.
        assert_eq!(r.get("input.keymap"), Some("de"));
    }
}
