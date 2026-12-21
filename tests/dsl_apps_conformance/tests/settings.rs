// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Settings conformance: the design artifacts' information architecture is
// mostly demo optics on purpose, so what these tests pin is the part that is
// NOT — the navigation state machine, and the two areas that reach a real
// service (`ui.theme.*` and the region keys).

mod common;

use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, Value, View};

struct SettingsSpy {
    sets: Vec<(String, String)>,
    /// `(method, arg)` per `svc.updates.*` call (TASK-0140).
    updates_calls: Vec<(String, String)>,
    /// Outcome the mutating updates verbs answer with — `Err(4)` is the
    /// policy deny (`ERR_SVC_DENIED`), the state the page must render.
    updates_action: Result<bool, u32>,
    /// The category of each `svc.shortcuts.list` call (TASK-0346 P3).
    shortcut_lists: Vec<String>,
    /// Program symbols — the status record is symbol-id keyed, mirroring
    /// the REAL row shape app-host's effect host builds (the hover_sweep
    /// rule: a simpler spy record green-lights a broken boot).
    symbols: Vec<String>,
}

impl SettingsSpy {
    fn sym(&self, name: &str) -> Option<u32> {
        self.symbols.iter().position(|s| s == name).map(|i| i as u32)
    }

    /// The REAL UpdateStat shape from app-host `effect_updates.rs`: all-Str
    /// fields, only interned symbols, sorted by symbol id.
    fn update_stat(&self) -> Value {
        let mut fields: Vec<(u32, Value)> = Vec::new();
        for (name, val) in [
            ("slot", "a"),
            ("pending", "-"),
            ("tries", "0"),
            ("committed", "yes"),
            ("synced", "yes"),
            ("floor", "1"),
            ("staged", ""),
        ] {
            if let Some(sym) = self.sym(name) {
                fields.push((sym, Value::Str(val.into())));
            }
        }
        fields.sort_by_key(|(s, _)| *s);
        Value::Record(fields)
    }
}

impl nexus_dsl_runtime::EffectHost for SettingsSpy {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        match (svc, method) {
            ("settings", "set") => {
                if let (Some(Value::Str(k)), Some(Value::Str(v))) = (args.first(), args.get(1)) {
                    self.sets.push((k.clone(), v.clone()));
                }
                Ok(Value::Bool(true))
            }
            ("updates", "status") => {
                self.updates_calls.push(("status".into(), String::new()));
                let stat = self.update_stat();
                Ok(Value::List(vec![stat]))
            }
            ("updates", "feed") => {
                self.updates_calls.push(("feed".into(), String::new()));
                Ok(Value::List(vec![Value::Str("os-B.nxs".into())]))
            }
            ("updates", "check") => {
                self.updates_calls.push(("check".into(), String::new()));
                Ok(Value::Int(1))
            }
            ("updates", "stage") => {
                let name = match args.first() {
                    Some(Value::Str(n)) => n.clone(),
                    _ => String::new(),
                };
                self.updates_calls.push(("stage".into(), name));
                self.updates_action.map(Value::Bool)
            }
            ("updates", "switch") => {
                self.updates_calls.push(("switch".into(), String::new()));
                self.updates_action.map(Value::Bool)
            }
            ("updates", "rollback") => {
                self.updates_calls.push(("rollback".into(), String::new()));
                self.updates_action.map(Value::Bool)
            }
            // The REAL row shape app-host's `effect_shortcuts.rs` builds from the registry's
            // listing: only interned symbols, sorted by symbol id.
            ("shortcuts", "list") => {
                let (Some(Value::Str(category)), Some(Value::Str(locale))) =
                    (args.first(), args.get(1))
                else {
                    return Err(2);
                };
                self.shortcut_lists.push(category.clone());
                let rows = shortcuts::listing(category, locale)
                    .into_iter()
                    .map(|row| {
                        let mut fields: Vec<(u32, Value)> = Vec::new();
                        for (name, value) in [
                            ("id", Value::Str(row.id.into())),
                            ("keys", Value::Str(row.keys)),
                            ("alt", Value::Str(row.alt)),
                            ("active", Value::Bool(row.active)),
                        ] {
                            if let Some(sym) = self.sym(name) {
                                fields.push((sym, value));
                            }
                        }
                        fields.sort_by_key(|(s, _)| *s);
                        Value::Record(fields)
                    })
                    .collect();
                Ok(Value::List(rows))
            }
            _ => Err(0),
        }
    }
}

struct Harness {
    view: View<'static>,
    device: FixtureEnv,
    symbols: Vec<String>,
    keys: Vec<u32>,
    host: SettingsSpy,
}

impl Harness {
    fn new() -> Self {
        // `View` borrows the program bytes; a test that returns the view has
        // to hand it something that outlives the call. Leaking one compile per
        // test case is cheaper than threading a lifetime through every helper.
        let nxir: &'static [u8] = Box::leak(common::compile("settings").into_boxed_slice());
        let device = FixtureEnv::tablet("landscape");
        let symbols = common::program_symbols(nxir);
        let keys = common::program_i18n_keys(nxir);
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let view = View::mount(nxir, &nexus_theme_tokens::BaseTokens, &device, &locale)
            .expect("settings mounts");
        let host = SettingsSpy {
            sets: Vec::new(),
            updates_calls: Vec::new(),
            updates_action: Ok(true),
            shortcut_lists: Vec::new(),
            symbols: symbols.clone(),
        };
        Self { view, device, symbols, keys, host }
    }

    fn send(&mut self, event: &str, case: &str, payload: Vec<Value>) {
        common::dispatch_with_keys(
            &mut self.view,
            &self.device,
            &mut self.host,
            &self.symbols,
            &self.keys,
            event,
            case,
            payload,
        );
    }

    fn texts(&self) -> Vec<String> {
        common::scene_texts(&self.view)
    }

    fn shows(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t == needle)
    }

    /// Taps every handler-bearing box inside the content pane's BODY until the
    /// spy records `key`.
    ///
    /// The bounds are not decoration. Left of 260 is the nav rail and above
    /// 110 is the top chrome plus the breadcrumb — and the breadcrumb
    /// dispatches `Back`, so a sweep that included it would navigate off the
    /// page after one tap and then keep tapping a stale box list.
    fn tap_content_until(&mut self, key: &str) -> bool {
        let boxes = common::layout_boxes(&self.view);
        let ids: Vec<usize> = self.view.handlers().iter().map(|(id, _)| *id).collect();
        for id in ids {
            let Some(b) = boxes.iter().find(|b| b.node_id == id) else { continue };
            if b.rect.width.as_i32() <= 0 || b.rect.height.as_i32() <= 0 {
                continue;
            }
            if b.rect.y.as_i32() < 110 || b.rect.x.as_i32() < 260 {
                continue;
            }
            let cx = b.rect.x + nexus_layout_types::FxPx::new(b.rect.width.as_i32() / 2);
            let cy = b.rect.y + nexus_layout_types::FxPx::new(b.rect.height.as_i32() / 2);
            let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
            let _ = self.view.pointer(
                &nexus_theme_tokens::BaseTokens,
                &self.device,
                &locale,
                &mut self.host,
                &boxes,
                "Tap",
                cx,
                cy,
            );
            if self.host.sets.iter().any(|(k, _)| k == key) {
                return true;
            }
        }
        false
    }
}

/// The app lands on the FIRST SECTION in browse mode — the design's initial
/// state (`nav: 'connections', mode: 'browse'`), not on the overview.
#[test]
fn settings_opens_on_the_connections_section() {
    let h = Harness::new();
    assert!(
        h.shows("MyHomeIsWhereMyWifiIs"),
        "landing must show the Connections rows: {:?}",
        h.texts()
    );
    // The sidebar shows each section's description once; the overview card grid would show it a
    // second time — it must NOT be the landing mode.
    let desc = "Wi-Fi, internet, Bluetooth, VPN";
    assert_eq!(
        h.texts().iter().filter(|t| *t == desc).count(),
        1,
        "the overview card grid must NOT be the landing mode"
    );
}

/// The overview is a MODE the user enters (app chip / sidebar header / ⋯
/// menu → GoOverview): all twelve cards with their descriptions — the one
/// place the full section list is proven complete. The card DESCRIPTIONS are
/// asserted twice each (not the titles): the sidebar carries the same full description under
/// each section (single line, ellipsised by the painter), the card is the second place.
#[test]
fn go_overview_shows_all_twelve_cards() {
    let mut h = Harness::new();
    h.send("NavEvent", "GoOverview", vec![]);
    let texts = h.texts();
    for desc in [
        "Wi-Fi, internet, Bluetooth, VPN",
        "Input devices, printers",
        "Output, input, tone mode",
        "Resolution, night mode",
        "Status bar, do not disturb",
        "Wallpaper, appearance",
        "Default apps",
        "Time, language, region",
        "Manage",
        "Biometric data",
        "Battery protection, usage",
        "Status, hardware",
    ] {
        let n = texts.iter().filter(|t| *t == desc).count();
        assert_eq!(n, 2, "overview misses the card for {desc} (sidebar + card): {texts:?}");
    }
}

/// Every sidebar id reaches its section. The ids ARE the section values, so
/// this is also the guard that `SectionView`'s chain and `NavSidebar`'s list
/// never drift apart: a typo in either shows the fall-through arm (Geräte
/// Info) instead of the section asked for.
#[test]
fn every_section_id_renders_its_own_section() {
    let cases = [
        ("connections", "MyHomeIsWhereMyWifiIs"),
        ("devices", "Pairing mode"),
        ("sound", "Tone mode & schedule"),
        ("display", "Refresh rate"),
        ("notif", "Badges on app icons"),
        ("personal", "Reduce transparency"),
        ("apps", "Ask before installing"),
        ("general", "Set automatically"),
        ("accounts", "Other accounts"),
        ("privacy", "Permission log"),
        ("power", "Usage per app"),
        ("info", "System update"),
    ];
    for (id, marker) in cases {
        let mut h = Harness::new();
        h.send("WindowEvent", "WinMenuPick", vec![Value::Str(id.into())]);
        assert!(h.shows(marker), "section {id} does not show {marker}: {:?}", h.texts());
    }
}

/// Back walks the design's chain: sub-page → section → overview. The
/// appearance page is the one sub-page that exists, so it is the only path
/// that exercises all three steps.
#[test]
fn back_walks_subpage_then_section_then_overview() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("personal".into())]);
    h.send("NavEvent", "OpenSub", vec![Value::Str("appearance".into())]);
    // Group headers are the overline style: the runtime upper-cases them.
    assert!(h.shows("ACCENT COLOUR"), "appearance sub-page did not open: {:?}", h.texts());

    h.send("NavEvent", "Back", vec![]);
    assert!(h.shows("Reduce transparency"), "back did not land on the section");
    assert!(!h.shows("ACCENT COLOUR"), "the sub-page is still showing");

    h.send("NavEvent", "Back", vec![]);
    assert!(h.shows("Biometric data"), "back did not land on the overview: {:?}", h.texts());
}

/// The appearance page's mode tiles reach the REAL theme chain — the design's
/// Hell/Dunkel write `ui.theme.mode` through `svc.settings`.
#[test]
fn appearance_mode_tiles_reach_settings_set() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("personal".into())]);
    h.send("NavEvent", "OpenSub", vec![Value::Str("appearance".into())]);
    assert!(h.tap_content_until("ui.theme.mode"), "no theme set reached the host");
}

/// All TEN design accents write: the built-in blue (as "blue"), the palette and both reds. A
/// swatch whose name settingsd refuses would tap dead, so the set of names is asserted here and
/// mirrored by settingsd's own validator tests.
#[test]
fn all_ten_accents_reach_settings_set() {
    let accents = [
        "blue", "teal", "green", "amber", "orange", "red", "crimson", "pink", "violet", "graphite",
    ];
    for accent in accents {
        let mut h = Harness::new();
        h.send("AppearanceEvent", "SetAccent", vec![Value::Str(accent.into())]);
        assert!(
            h.host.sets.iter().any(|(k, v)| k == "ui.theme.accent" && v == accent),
            "accent {accent} never reached the host: {:?}",
            h.host.sets
        );
    }
}

/// The app-icon style and the folder colour write their settingsd keys (RFC-0083 amendment
/// 2026-12-20): windowd pushes them to every app-host, so every icon and folder follows.
#[test]
fn icon_style_and_folder_picks_reach_their_keys() {
    let mut h = Harness::new();
    h.send("AppearanceEvent", "SetIconStyle", vec![Value::Str("tinted".into())]);
    h.send("AppearanceEvent", "SetFolder", vec![Value::Str("violet".into())]);
    let set = |k: &str, v: &str| h.host.sets.iter().any(|(sk, sv)| sk == k && sv == v);
    assert!(set("ui.icon.style", "tinted"), "{:?}", h.host.sets);
    assert!(set("ui.folder.color", "violet"), "{:?}", h.host.sets);
}

/// "Automatisch" is drawn disabled and never selected: windowd has no auto mode. Every control
/// of the page tapped, no write names a mode other than light or dark, and the section row names
/// the mode the device is in.
#[test]
fn the_auto_tile_is_disabled_and_never_selected() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("personal".into())]);
    assert!(
        h.texts().iter().any(|t| t.starts_with("Dark · Teal · ")),
        "the row names the device's mode and accent: {:?}",
        h.texts()
    );
    h.send("NavEvent", "OpenSub", vec![Value::Str("appearance".into())]);
    let _ = h.tap_content_until("no-such-key");
    let modes: Vec<&str> =
        h.host.sets.iter().filter(|(k, _)| k == "ui.theme.mode").map(|(_, v)| v.as_str()).collect();
    assert!(modes.iter().all(|m| *m == "light" || *m == "dark"), "{modes:?}");
}

/// The page's rings and names read the device env — the truth the Control Center writes too —
/// never a copy in the app's store.
#[test]
fn settings_rings_follow_device_fields() {
    let mut h = Harness::new();
    h.device.theme = "light";
    h.device.accent = "violet";
    h.device.icon_style = "tinted";
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("personal".into())]);
    assert!(h.shows("Light · Violet · Icons Tinted"), "{:?}", h.texts());
    h.send("NavEvent", "OpenSub", vec![Value::Str("appearance".into())]);
    assert!(h.shows("Violet") && h.shows("Tinted"), "the header names: {:?}", h.texts());
}

/// The style tiles draw three REAL app icons each, in the tile's style; the folder tiles draw
/// the real folder icon in six colours — the same plane art Stash's folders are.
#[test]
fn the_folder_tiles_draw_the_folder_glyph_in_six_colours() {
    use nexus_layout_types::ShapeKind;
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("personal".into())]);
    h.send("NavEvent", "OpenSub", vec![Value::Str("appearance".into())]);
    let boxes = common::layout_boxes(&h.view);
    let arts: Vec<_> = boxes
        .iter()
        .filter_map(|b| match &b.visual.shape {
            ShapeKind::Planes(art) => Some(art),
            _ => None,
        })
        .collect();
    let folders: Vec<_> = arts.iter().filter(|a| (a.w, a.h) == (44, 34)).collect();
    assert_eq!(folders.len(), 6, "six folder tiles");
    let mut fronts: Vec<_> = folders.iter().map(|a| a.used()[1].top).collect();
    fronts.dedup();
    assert_eq!(fronts.len(), 6, "six colours: {fronts:?}");
    let icons = arts.iter().filter(|a| (a.w, a.h) == (34, 34)).count();
    assert_eq!(icons, 12, "four style tiles of three real icons");
}

/// The region pickers are the second real area: language, time zone and
/// keyboard layout each write the settingsd key their service consumes.
#[test]
fn region_picks_reach_their_settings_keys() {
    let cases = [
        ("SetLocale", "en-US", "ui.locale"),
        ("SetZone", "Asia/Tokyo", "time.zone"),
        ("SetKeymap", "us", "input.keymap"),
        ("SetCountry", "US", "region.country"),
        ("SetHourFmt", "12h", "time.format"),
    ];
    for (case, value, key) in cases {
        let mut h = Harness::new();
        h.send("RegionEvent", case, vec![Value::Str(value.into())]);
        assert!(
            h.host.sets.iter().any(|(k, v)| k == key && v == value),
            "{case} did not write {key}: {:?}",
            h.host.sets
        );
    }
}

/// The ⋮ menu's "Ansicht" options shape how the tree is DRAWN and reach no service: descriptions
/// off hides every row subtitle, "Sidebar kompakt" drops the sidebar's description line, and
/// "Erweiterte Optionen" reveals the `advanced` group (Sound > Barrierefreiheit > Mono-Audio).
#[test]
fn view_options_shape_the_tree_and_write_nothing() {
    let mut h = Harness::new();
    assert!(h.shows("MyHomeIsWhereMyWifiIs"), "the row subtitle is on by default");
    h.send("ViewEvent", "ToggleSubtitles", vec![]);
    assert!(!h.shows("MyHomeIsWhereMyWifiIs"), "descriptions off must hide the row subtitle");
    h.send("ViewEvent", "ToggleSubtitles", vec![]);
    assert!(h.shows("MyHomeIsWhereMyWifiIs"), "the option toggles back");

    assert!(h.shows("Output, input, tone mode"), "the sidebar shows the full description");
    h.send("ViewEvent", "ToggleSidebarDesc", vec![]);
    assert!(!h.shows("Output, input, tone mode"), "compact sidebar is one line per item");

    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("sound".into())]);
    assert!(!h.shows("Mono audio"), "the advanced group is hidden by default");
    h.send("ViewEvent", "ToggleAdvanced", vec![]);
    assert!(h.shows("Mono audio"), "advanced options reveal Barrierefreiheit > Mono-Audio");
    assert!(h.host.sets.is_empty(), "a view option wrote a setting: {:?}", h.host.sets);
}

/// S27: the Bluetooth row names the connected device only while Bluetooth is on (its switch is a
/// demo field the sweep flips by tapping), and "Nicht stören" reads "On until 18:00" / "Off".
#[test]
fn state_dependent_subtitles_follow_their_switches() {
    let mut h = Harness::new();
    assert!(!h.shows("Nexus Buds Pro connected"), "Bluetooth is off: no device subtitle");
    assert!(
        h.tap_content_until_shows("Nexus Buds Pro connected"),
        "switching Bluetooth on names the device"
    );

    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("notif".into())]);
    assert!(!h.shows("On until 18:00"), "do-not-disturb starts off");
    assert!(
        h.tap_content_until_shows("On until 18:00"),
        "switching do-not-disturb on says until when"
    );
}

/// S32: the tiling rows are v3 row kinds — the two on/off settings are toggle rows whose tap
/// writes the opposite value, the margin is a select row whose picker writes `ui.tile.margin`
/// and closes.
#[test]
fn tiling_rows_are_toggles_and_a_select() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("personal".into())]);
    // Handler 0 is the Erscheinungsbild row (it navigates); handler 1 is the edges toggle row.
    h.tap_content_nth(1);
    assert!(
        h.host.sets.iter().any(|(k, v)| k == "ui.tile.edges" && v == "off"),
        "edges default to on, the tap writes off: {:?}",
        h.host.sets
    );

    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("personal".into())]);
    h.send("RegionEvent", "OpenPicker", vec![Value::Str("margin".into())]);
    // The sheet's title is an overline: the runtime upper-cases it.
    assert!(
        h.shows("TILED WINDOWS HAVE MARGINS"),
        "the margin sheet did not open: {:?}",
        h.texts()
    );
    h.send("TilingEvent", "SetTileMargin", vec![Value::Str("16".into())]);
    assert!(
        h.host.sets.iter().any(|(k, v)| k == "ui.tile.margin" && v == "16"),
        "the pick did not write ui.tile.margin: {:?}",
        h.host.sets
    );
    assert!(!h.shows("TILED WINDOWS HAVE MARGINS"), "the margin sheet is still open after a pick");
    assert!(!h.shows("Small"), "the sheet's options are gone with it");
    assert!(h.shows("Large"), "the select shows the picked value");
}

/// Opening a picker sheet closes on pick: the sheet is an `.overlay()` that
/// swallows every tap while it is up, so a pick that left it open would trap
/// the window.
#[test]
fn picking_a_value_closes_the_picker_sheet() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("general".into())]);
    h.send("RegionEvent", "OpenPicker", vec![Value::Str("zone".into())]);
    assert!(h.shows("Los Angeles"), "the zone sheet did not open: {:?}", h.texts());

    h.send("RegionEvent", "SetZone", vec![Value::Str("Asia/Tokyo".into())]);
    assert!(!h.shows("Los Angeles"), "the sheet is still open after a pick");
}

/// A demo switch is exactly that: it flips on screen and reaches no service.
/// This is the line between the two halves of the app, so it is asserted
/// rather than assumed.
#[test]
fn demo_switches_reach_no_service() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("privacy".into())]);
    let _ = h.tap_content_until("nothing.will.match");
    assert!(h.host.sets.is_empty(), "a demo section wrote a setting: {:?}", h.host.sets);
}

/// Taps exactly the `n`th handler-bearing box of the content pane's body (same bounds as
/// `tap_content_until`) — for a section whose first row navigates, where a sweep would walk off
/// the page after one tap.
impl Harness {
    fn tap_content_nth(&mut self, n: usize) {
        let boxes = common::layout_boxes(&self.view);
        let hit: Vec<_> = self
            .view
            .handlers()
            .iter()
            .filter_map(|(id, _)| boxes.iter().find(|b| b.node_id == *id))
            .filter(|b| {
                b.rect.width.as_i32() > 0
                    && b.rect.height.as_i32() > 0
                    && b.rect.y.as_i32() >= 110
                    && b.rect.x.as_i32() >= 260
            })
            .map(|b| {
                (
                    b.rect.x + nexus_layout_types::FxPx::new(b.rect.width.as_i32() / 2),
                    b.rect.y + nexus_layout_types::FxPx::new(b.rect.height.as_i32() / 2),
                )
            })
            .collect();
        let (cx, cy) = hit[n];
        let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
        let _ = self.view.pointer(
            &nexus_theme_tokens::BaseTokens,
            &self.device,
            &locale,
            &mut self.host,
            &boxes,
            "Tap",
            cx,
            cy,
        );
    }
}

/// Like `tap_content_until`, but the goal is a rendered text instead of a
/// recorded write — used to walk INTO the updates sub-page via its real row.
impl Harness {
    fn tap_content_until_shows(&mut self, needle: &str) -> bool {
        let boxes = common::layout_boxes(&self.view);
        let ids: Vec<usize> = self.view.handlers().iter().map(|(id, _)| *id).collect();
        for id in ids {
            let Some(b) = boxes.iter().find(|b| b.node_id == id) else { continue };
            if b.rect.width.as_i32() <= 0 || b.rect.height.as_i32() <= 0 {
                continue;
            }
            if b.rect.y.as_i32() < 110 || b.rect.x.as_i32() < 260 {
                continue;
            }
            let cx = b.rect.x + nexus_layout_types::FxPx::new(b.rect.width.as_i32() / 2);
            let cy = b.rect.y + nexus_layout_types::FxPx::new(b.rect.height.as_i32() / 2);
            let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
            let _ = self.view.pointer(
                &nexus_theme_tokens::BaseTokens,
                &self.device,
                &locale,
                &mut self.host,
                &boxes,
                "Tap",
                cx,
                cy,
            );
            if self.shows(needle) {
                return true;
            }
        }
        false
    }
}

/// TASK-0140: the Info section's "System update" row pushes the updates
/// sub-page, and entering it loads SERVICE truth (status → feed → check
/// chain) — the fields on screen are the spy's record values, not app-made.
#[test]
fn info_update_row_opens_updates_and_shows_service_truth() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("info".into())]);
    assert!(
        h.tap_content_until_shows("UPDATE STATUS"),
        "the System update row did not open the updates sub-page: {:?}",
        h.texts()
    );
    assert!(h.shows("Active slot"), "status rows missing: {:?}", h.texts());
    assert!(h.shows("a"), "the active-slot VALUE must come from the service record");
    assert!(h.shows("os-B.nxs"), "the feed candidate must be listed: {:?}", h.texts());
    let methods: Vec<&str> = h.host.updates_calls.iter().map(|(m, _)| m.as_str()).collect();
    assert!(
        methods.contains(&"status") && methods.contains(&"feed") && methods.contains(&"check"),
        "entering the page must run the status→feed→check chain: {methods:?}"
    );
}

/// A policy deny (`updates.manage`, ERR_SVC_DENIED = 4) renders as its own
/// honest state — never a fake success, never a generic failure.
#[test]
fn updates_action_denied_renders_the_denied_state() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("info".into())]);
    h.send("NavEvent", "OpenSub", vec![Value::Str("updates".into())]);
    h.host.updates_action = Err(4);
    h.send("UpdatesEvent", "UpdSwitch", vec![]);
    assert!(h.shows("Not permitted"), "deny must render its own state: {:?}", h.texts());

    // A transport failure is NOT the denied state.
    h.host.updates_action = Err(1);
    h.send("UpdatesEvent", "UpdRollback", vec![]);
    assert!(h.shows("Action failed"), "failure must render as failure: {:?}", h.texts());
}

/// Tapping a feed candidate asks the ENGINE to stage it (`svc.updates.stage`
/// with the candidate name) and a completed action re-reads the status.
#[test]
fn updates_stage_tap_reaches_the_engine() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("info".into())]);
    h.send("NavEvent", "OpenSub", vec![Value::Str("updates".into())]);
    let before = h.host.updates_calls.iter().filter(|(m, _)| m == "status").count();
    let _ = h.tap_content_until("nothing.will.match");
    assert!(
        h.host.updates_calls.iter().any(|(m, a)| m == "stage" && a == "os-B.nxs"),
        "no stage call with the candidate name: {:?}",
        h.host.updates_calls
    );
    let after = h.host.updates_calls.iter().filter(|(m, _)| m == "status").count();
    assert!(after > before, "a completed action must re-read the status");
}

/// TASK-0346 P3: `Allgemeine Verwaltung › Tastaturkurzbefehle` opens a window over the settings
/// window that lists the shortcut registry — on its first category, a category tap lists that
/// category, every row's chord is the registry's, rebinding is drawn but takes no tap, a shortcut
/// nothing acts on yet says so, and "Done" closes the window.
#[test]
fn general_shortcuts_row_opens_the_registry_window() {
    let mut h = Harness::new();
    h.send("WindowEvent", "WinMenuPick", vec![Value::Str("general".into())]);
    assert!(h.shows("Keyboard shortcuts"), "the General section's row: {:?}", h.texts());
    assert!(!h.shows("Left half"), "the window is closed until the row is tapped");
    assert!(
        h.tap_content_until_shows("Left half"),
        "the shortcuts row did not open the window: {:?}",
        h.texts()
    );
    assert_eq!(h.host.shortcut_lists.last().map(String::as_str), Some("windows"));
    assert!(h.shows("Super+Ctrl+←"), "the registry's chord: {:?}", h.texts());
    assert!(h.shows("Super+Ctrl+R"), "an alternate chord: {:?}", h.texts());
    assert!(h.shows("Windows") && h.shows("Text editing"), "the categories: {:?}", h.texts());
    let changes = h.texts().iter().filter(|t| *t == "Change").count();
    assert_eq!(changes, shortcuts::listing("windows", "").len(), "one Change per row");

    h.send("ShortcutsEvent", "ScPick", vec![Value::Str("text".into())]);
    assert_eq!(h.host.shortcut_lists.last().map(String::as_str), Some("text"));
    assert!(h.shows("Copy") && h.shows("Ctrl+C"), "{:?}", h.texts());
    assert!(h.shows("Redo") && h.shows("Ctrl+Shift+Z") && h.shows("Ctrl+Y"));
    assert!(!h.shows("Left half"), "the windows rows left with their category");

    h.send("ShortcutsEvent", "ScPick", vec![Value::Str("input".into())]);
    assert!(h.shows("Next input source") && h.shows("Not available yet"), "{:?}", h.texts());
    assert!(h.shows("Restore defaults") && h.shows("Done"), "the footer is drawn");

    h.send("ShortcutsEvent", "ScClose", vec![]);
    assert!(!h.shows("Next input source"), "Done closes the window: {:?}", h.texts());
    assert!(h.shows("Keyboard shortcuts"), "the General section is still there");
}
