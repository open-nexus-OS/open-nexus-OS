// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The shell's status panels (design artifacts: panels). Most of what these panels
// show is demo optics by agreement — so what is pinned here is the part that
// is NOT: which panels EXIST per mode, the two controls that reach a real
// service, and the promise that nothing else does.
//
// The mode axis is the reason for most of it. WLAN, Ton and Batterie exist
// only in desktop mode; in touch modes their contents fold into the Control
// Center. A panel id that opened nothing would strand the shell in a state
// with no visible way back out, so "opens in desktop" and "opens nothing in
// tablet" are both assertions.

mod common;

use common::wlan;

use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, Value, View};

/// Records `settings.set` and `shell.activate` and counts everything else, so
/// an accidental service call in a demo store shows up in `other` rather than
/// as a silently satisfied `Ok`.
#[derive(Default)]
struct SettingsSpy {
    sets: Vec<(String, String)>,
    activated: Vec<String>,
    other: usize,
}

impl nexus_dsl_runtime::EffectHost for SettingsSpy {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        if (svc, method) == ("settings", "set") {
            if let (Some(Value::Str(k)), Some(Value::Str(v))) = (args.first(), args.get(1)) {
                self.sets.push((k.clone(), v.clone()));
            }
            return Ok(Value::Bool(true));
        }
        if (svc, method) == ("shell", "activate") {
            if let Some(Value::Str(id)) = args.first() {
                self.activated.push(id.clone());
            }
            return Ok(Value::Bool(true));
        }
        self.other += 1;
        // Every other service answers with an empty list: the launcher's root
        // effect binds `bundlemgr.enumerate` as a collection, and a `Bool`
        // there fails the whole plan with `TypeMismatch` — which would make
        // this harness, not the shell, the thing under test.
        Ok(Value::List(Vec::new()))
    }
}

struct Shell {
    view: View<'static>,
    device: FixtureEnv,
    symbols: Vec<String>,
    keys: Vec<u32>,
    host: SettingsSpy,
}

impl Shell {
    fn new(device: FixtureEnv) -> Self {
        let nxir: &'static [u8] = Box::leak(common::compile("desktop-shell").into_boxed_slice());
        let symbols = common::program_symbols(nxir);
        let keys = common::program_i18n_keys(nxir);
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let view = View::mount(nxir, &nexus_theme_tokens::BaseTokens, &device, &locale)
            .expect("the shell mounts");
        Self { view, device, symbols, keys, host: SettingsSpy::default() }
    }

    fn desktop() -> Self {
        Self::new(FixtureEnv::desktop())
    }

    fn tablet() -> Self {
        Self::new(FixtureEnv::tablet("landscape"))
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

    fn radio(&mut self, radio: wlan::Radio, nets: &[wlan::Net]) {
        let payload = wlan::payload(&self.symbols, radio, nets);
        self.send("WlanEvent", "RadioChanged", payload);
    }

    fn open(&mut self, panel: &str) {
        self.send("PanelEvent", "SetPanel", vec![Value::Str(panel.to_string())]);
    }

    /// A tap at (x, y), routed through the scene's handler boxes as windowd's
    /// pointer would route it.
    fn tap(&mut self, x: i32, y: i32) {
        let boxes = common::layout_boxes(&self.view);
        let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
        self.view
            .pointer(
                &nexus_theme_tokens::BaseTokens,
                &self.device,
                &locale,
                &mut self.host,
                &boxes,
                "Tap",
                nexus_layout_types::FxPx::new(x),
                nexus_layout_types::FxPx::new(y),
            )
            .expect("pointer");
    }

    /// The tap targets below the bar as (x, y, w, h).
    fn targets(&self) -> Vec<(i32, i32, i32, i32)> {
        let handlers: Vec<usize> = self.view.handlers().iter().map(|(id, _)| *id).collect();
        let mut out: Vec<_> = common::layout_boxes(&self.view)
            .iter()
            .filter(|b| handlers.contains(&b.node_id) && b.rect.y.0 > 36)
            .map(|b| (b.rect.x.0, b.rect.y.0, b.rect.width.0, b.rect.height.0))
            .collect();
        out.sort_by_key(|&(x, y, _, _)| (y, x));
        out
    }

    /// Whether the scene shows `text` — in the baked English strings the
    /// identity locale renders.
    fn shows(&self, text: &str) -> bool {
        common::scene_texts(&self.view).iter().any(|t| t == text)
    }

    /// The open panel's own box: the widest surface below the 36px bar. Every
    /// panel in the design is 288..330 wide and none of the shell's other
    /// chrome down there is, so width alone identifies it.
    fn open_panel_width(&self) -> Option<i32> {
        common::layout_boxes(&self.view)
            .iter()
            .filter(|b| b.rect.y.0 >= 36 && b.rect.height.0 > 100)
            .map(|b| b.rect.width.0)
            .filter(|w| (280..=340).contains(w))
            .max()
    }
}

/// Every panel the desktop bar can open actually opens, at the width the
/// design specifies. The widths are the identity check: a wrong one means a
/// panel rendered through the wrong branch.
#[test]
fn desktop_opens_all_six_panels_at_their_design_widths() {
    let mut shell = Shell::desktop();
    for (panel, width) in [
        ("control", 328),
        ("notifications", 330),
        ("calendar", 288),
        ("wifi", 300),
        ("sound", 292),
        ("battery", 300),
    ] {
        shell.open(panel);
        assert_eq!(
            shell.open_panel_width(),
            Some(width),
            "panel `{panel}` did not render at {width}px in desktop mode"
        );
        shell.open(panel); // toggles closed — the same pill closes what it opened
        assert_eq!(shell.open_panel_width(), None, "tapping `{panel}` again must close it");
    }
}

/// Touch modes have exactly three panels. WLAN/Ton/Batterie fold into the
/// Control Center there, so their ids must render NOTHING rather than a panel
/// no pill can reach.
#[test]
fn touch_mode_has_only_three_panels() {
    let mut shell = Shell::tablet();
    for (panel, width) in [("control", 328), ("notifications", 330), ("calendar", 288)] {
        shell.open(panel);
        assert_eq!(
            shell.open_panel_width(),
            Some(width),
            "panel `{panel}` must exist in touch mode too"
        );
        shell.open(panel);
    }
    for panel in ["wifi", "sound", "battery"] {
        shell.open(panel);
        assert_eq!(
            shell.open_panel_width(),
            None,
            "`{panel}` has no panel in touch mode — its contents live in the \
             Control Center, and rendering it here would be unreachable UI"
        );
        shell.open(panel);
    }
}

/// One panel at a time. Opening another must close the first — the design's
/// rule, and the reason `panel` is a single `Str` rather than a set.
#[test]
fn opening_a_second_panel_closes_the_first() {
    let mut shell = Shell::desktop();
    shell.open("calendar");
    assert_eq!(shell.open_panel_width(), Some(288));
    shell.open("battery");
    assert_eq!(
        shell.open_panel_width(),
        Some(300),
        "the calendar must be gone, not stacked behind the battery panel"
    );
}

/// The outside-tap backdrop closes whatever is open, from any panel.
#[test]
fn the_backdrop_closes_every_panel() {
    let mut shell = Shell::desktop();
    for panel in ["control", "notifications", "calendar", "wifi", "sound", "battery"] {
        shell.open(panel);
        shell.open(""); // what the full-bleed layer dispatches
        assert_eq!(shell.open_panel_width(), None, "`{panel}` survived an outside tap");
    }
}

/// The Ansichtsmodus tile is one of the two REAL controls: it writes
/// `ui.shell.mode`, and it writes the mode it is NOT currently in.
#[test]
fn the_view_mode_tile_writes_the_other_shell_mode() {
    let mut desktop = Shell::desktop();
    desktop.open("control");
    desktop.send("ControlEvent", "SetMode", vec![Value::Str("tablet".into())]);
    assert_eq!(
        desktop.host.sets,
        vec![("ui.shell.mode".to_string(), "tablet".to_string())],
        "from desktop the tile must switch TO tablet"
    );

    let mut tablet = Shell::tablet();
    tablet.open("control");
    tablet.send("ControlEvent", "SetMode", vec![Value::Str("desktop".into())]);
    assert_eq!(
        tablet.host.sets,
        vec![("ui.shell.mode".to_string(), "desktop".to_string())],
        "and from tablet, back to desktop"
    );
}

/// The Erscheinungsbild button is the other real control: it writes
/// `ui.theme.mode`. Both directions, because a single button that can only
/// switch one way is the bug `device.theme` was added to prevent.
#[test]
fn the_appearance_button_writes_both_theme_modes() {
    for (from, to) in [("dark", "light"), ("light", "dark")] {
        let mut env = FixtureEnv::desktop();
        env.theme = from;
        let mut shell = Shell::new(env);
        shell.open("control");
        shell.send("ControlEvent", "SetTheme", vec![Value::Str(to.into())]);
        assert_eq!(
            shell.host.sets,
            vec![("ui.theme.mode".to_string(), to.to_string())],
            "in {from} mode the button must write {to}"
        );
    }
}

/// The button SHOWS the mode it is in. `device.theme` is what makes that
/// possible, so the two themes must produce different trees — otherwise the
/// moon and the sun are the same node and the readback is decorative.
#[test]
fn the_appearance_button_renders_differently_per_theme() {
    let structure = |theme: &'static str| {
        let mut env = FixtureEnv::desktop();
        env.theme = theme;
        let mut shell = Shell::new(env);
        shell.open("control");
        common::layout_boxes(&shell.view)
            .iter()
            .filter_map(|b| b.visual.background)
            .map(|c| (c.r, c.g, c.b, c.a))
            .collect::<Vec<_>>()
    };
    assert_ne!(
        structure("dark"),
        structure("light"),
        "the Control Center must paint a different appearance button per theme — \
         moon on modeTablet while dark, sun on warning while light"
    );
}

/// The promise behind "the rest is a mock": every demo control changes state
/// and reaches NO service. If one of these ever needs a service, it gets an
/// `@effect` and its own assertion — not a silent call from a reducer.
#[test]
fn every_demo_control_reaches_no_service() {
    let mut shell = Shell::desktop();
    shell.open("control");
    for (event, case, payload) in [
        ("ConnEvent", "ToggleBluetooth", vec![]),
        ("ConnEvent", "ToggleBtDevice", vec![Value::Str("watch".into())]),
        ("PanelEvent", "CcOpen", vec![Value::Str("bluetooth".into())]),
        ("PanelEvent", "CcBack", vec![]),
        ("SoundEvent", "PickOutput", vec![Value::Str("headphones".into())]),
        ("SoundEvent", "PickInput", vec![Value::Str("micExternal".into())]),
        ("PowerEvent", "PickProfile", vec![Value::Str("saver".into())]),
        ("PowerEvent", "ToggleNoStandby", vec![]),
        ("CalEvent", "CalPrev", vec![]),
        ("CalEvent", "CalNext", vec![]),
        ("CalEvent", "CalSelect", vec![Value::Int(12)]),
        ("NotifEvent", "ClearAll", vec![]),
        ("ControlEvent", "ToggleMute", vec![]),
    ] {
        shell.send(event, case, payload);
    }
    assert!(
        shell.host.sets.is_empty() && shell.host.activated.is_empty() && shell.host.other == 0,
        "a demo control reached a service: {:?} {:?} (+{} other calls)",
        shell.host.sets,
        shell.host.activated,
        shell.host.other
    );
}

/// Mute and the volume slider are ONE state (design §6). Muting must move the
/// slider, or the Control Center and the Ton panel can disagree about silence.
#[test]
fn mute_and_the_volume_slider_are_one_state() {
    let mut shell = Shell::desktop();
    shell.open("sound");
    let fills = |v: &View| {
        // The slider fill is the only box that is exactly the track's height.
        common::layout_boxes(v)
            .iter()
            .filter(|b| b.rect.height.0 == 28 && b.rect.width.0 > 0)
            .map(|b| b.rect.width.0)
            .collect::<Vec<_>>()
    };
    let before = fills(&shell.view);
    shell.send("ControlEvent", "ToggleMute", vec![]);
    let muted = fills(&shell.view);
    assert_ne!(before, muted, "muting must collapse the slider fill, not just recolour a button");
    shell.send("ControlEvent", "ToggleMute", vec![]);
    assert_eq!(fills(&shell.view), before, "un-muting must bring the fill back");
}

/// The cells of a month as app-host's clock sends them (`CalendarEvent::Month`): `lead` days of
/// the month before, then `len` days, padded with the month after to whole weeks.
fn month_cells(symbols: &[String], lead: u8, len: u8, before: u8, today: u8) -> Value {
    let sym = |n: &str| symbols.iter().position(|s| s == n).expect(n) as u32;
    let total = (u32::from(lead) + u32::from(len)).div_ceil(7) * 7;
    let cells = (0..total)
        .map(|cell| {
            let n = cell as i32 - i32::from(lead) + 1;
            let (day, out) = if n < 1 {
                ((i32::from(before) + n) as u8, true)
            } else if n > i32::from(len) {
                ((n - i32::from(len)) as u8, true)
            } else {
                (n as u8, false)
            };
            let mut fields = vec![
                (sym("cell"), Value::Int(i64::from(cell))),
                (sym("day"), Value::Int(i64::from(day))),
                (sym("label"), Value::Str(day.to_string())),
                (sym("out"), Value::Bool(out)),
                (sym("today"), Value::Bool(!out && day == today)),
            ];
            fields.sort_by_key(|(s, _)| *s);
            Value::Record(fields)
        })
        .collect();
    Value::List(cells)
}

/// The calendar pages between the three months the clock sends and stops at the ends.
/// Clamping rather than wrapping is the honest behaviour for three months.
#[test]
fn the_calendar_pages_and_clamps() {
    let mut shell = Shell::desktop();
    shell.open("calendar");
    let month = |v: &View| common::scene_texts(v).join("|");
    let empty = month(&shell.view);
    // November, December (today the 18th) and January, as the clock sends them.
    let sent = [
        (0, "November 2026", 0, 6, 30, 31),
        (1, "December 2026", 18, 1, 31, 30),
        (2, "January 2027", 0, 4, 31, 31),
    ];
    for (index, title, today, lead, len, before) in sent {
        let days = month_cells(&shell.symbols, lead, len, before, today);
        shell.send(
            "CalendarEvent",
            "Month",
            vec![Value::Int(index), Value::Str(title.into()), Value::Int(i64::from(today)), days],
        );
    }
    let now = month(&shell.view);
    assert_ne!(empty, now, "the month the clock sent is on screen");
    assert!(now.contains("December 2026"), "today's month opens: {now}");

    shell.send("CalEvent", "CalNext", vec![]);
    let next = month(&shell.view);
    assert_ne!(now, next, "next must actually change the grid");
    assert!(next.contains("January 2027"));
    shell.send("CalEvent", "CalNext", vec![]);
    assert_eq!(month(&shell.view), next, "past the last month it must clamp, not wrap");

    // A day selection only highlights: the same month stays on screen (v3 has no
    // "Heute" button — today is selected by default).
    shell.send("CalEvent", "CalSelect", vec![Value::Int(12)]);
    assert_eq!(month(&shell.view), next, "selecting a day must not page the month");

    shell.send("CalEvent", "CalPrev", vec![]);
    assert_eq!(month(&shell.view), now, "previous returns to the current month");
    shell.send("CalEvent", "CalPrev", vec![]);
    let prev = month(&shell.view);
    assert_ne!(now, prev);
    assert!(prev.contains("November 2026"));
    shell.send("CalEvent", "CalPrev", vec![]);
    assert_eq!(month(&shell.view), prev, "and it clamps at the first month too");
}

/// The WLAN list is inert while the radio is off: the card says "WLAN ist
/// aus" and holds nothing to tap. A list behind a switch that is off and still
/// took taps would change the selection behind the user's back.
#[test]
fn the_network_list_takes_no_taps_while_wifi_is_off() {
    let mut shell = Shell::desktop();
    shell.radio(wlan::JOINED, &wlan::STREET);
    shell.open("wifi");
    let handlers = |v: &View| v.handlers().len();
    let live = handlers(&shell.view);

    shell.radio(wlan::OFF, &[]); // radio off ⇒ the empty card
    let off = handlers(&shell.view);
    assert!(off < live, "switching WLAN off must remove the list's tap handlers ({live} → {off})");
    assert!(
        common::scene_texts(&shell.view).iter().any(|t| t == "WLAN is off"),
        "the off card says the radio is off"
    );

    shell.radio(wlan::JOINED, &wlan::STREET);
    assert_eq!(handlers(&shell.view), live, "and restore them when the master comes back");
}

/// The Control Center's tiles must be tappable across their WHOLE painted
/// width, not just their middle.
///
/// This is the bug that once made the mode switch feel dead: two `.grow(1)`
/// columns (flex-grow over an AUTO basis) came out 17px apart, the narrower
/// tile's box stopped short of its card, and a tap in that gap fell through to
/// the panel's `PanelNoop` absorber. Asserting the CENTRE only would still pass
/// with the bug present, which is why this walks the edges.
///
/// The WLAN and Bluetooth tiles are SPLIT (design artifacts: TopbarPanels
/// `.tile.split`): the circle switches the radio, the body opens the connection
/// list. Circle and body together span exactly the width of a whole tile, with
/// no seam between them.
#[test]
fn the_control_center_tiles_are_tappable_across_their_whole_width() {
    let mut shell = Shell::desktop();
    shell.radio(wlan::JOINED, &wlan::STREET);
    shell.open("control");
    // The tile grid's tap targets: 43px tall (RFC-0116 type: caption 14 +
    // caption2 13 + padding 8×2) — per row the circle, the body, the whole tile.
    let all = shell.targets();
    let tiles: Vec<_> = all.iter().copied().filter(|t| t.3 == 43).collect();
    assert_eq!(
        tiles.len(),
        6,
        "two split tiles and two whole tiles; tap targets (x, y, w, h): {all:?}"
    );
    for row in tiles.chunks(3) {
        let (circle, body, whole) = (row[0], row[1], row[2]);
        assert_eq!(
            circle.0 + circle.2,
            body.0,
            "the circle and the body meet without a seam: {row:?}"
        );
        assert_eq!(circle.2 + body.2, whole.2, "equal columns (grid 1fr 1fr): {row:?}");
    }

    // The view-mode tile is the bottom-right one. Tap its extremes.
    let (x, y, w, h) = tiles[5];
    for (label, tx) in [("left edge", x + 1), ("centre", x + w / 2), ("right edge", x + w - 2)] {
        shell.host.sets.clear();
        shell.tap(tx, y + h / 2);
        assert_eq!(
            shell.host.sets,
            vec![("ui.shell.mode".to_string(), "tablet".to_string())],
            "a tap on the tile's {label} must switch the shell mode"
        );
    }

    // The WLAN circle switches the radio and opens nothing; the body's far
    // edge opens the WLAN list in the same panel.
    let (circle, body) = (tiles[0], tiles[1]);
    assert!(shell.shows("Harbour"), "the WLAN tile names the network in use");
    shell.host.sets.clear();
    shell.tap(circle.0 + circle.2 / 2, circle.1 + circle.3 / 2);
    assert_eq!(
        shell.host.sets,
        vec![("net.wlan".to_string(), "off".to_string())],
        "a tap on the circle switches WLAN off"
    );
    assert!(!shell.shows("WLAN Settings …"), "and opens no list");
    shell.tap(body.0 + body.2 - 2, body.1 + body.3 / 2);
    assert!(shell.shows("WLAN Settings …"), "a tap on the body opens the WLAN list");
}

/// The connection list slides IN to the Control Center and goes back to it, and
/// the Bluetooth list's devices connect and disconnect with a tap. Closing the
/// panel forgets the list: the next open shows the tiles again.
#[test]
fn the_control_center_opens_a_connection_list_and_comes_back() {
    let mut shell = Shell::desktop();
    shell.open("control");
    let grid = shell.targets().len();
    let slides = |v: &View| {
        v.animations().iter().any(|(_, i)| {
            i.kind == nexus_dsl_runtime::AnimKind::Transition
                && i.token == animation::MotionToken::SlideInline.id()
        })
    };
    assert!(!slides(&shell.view), "the tiles carry no side entrance");
    shell.send("PanelEvent", "CcOpen", vec![Value::Str("bluetooth".into())]);
    assert!(slides(&shell.view), "the list slides in from the trailing side (`slideInline`)");
    assert!(shell.shows("Bluetooth is off"), "Bluetooth starts off: the list says so");
    shell.send("ConnEvent", "ToggleBluetooth", vec![]);
    assert!(
        shell.shows("My devices") && shell.shows("Kitchen speaker"),
        "on, it lists the devices"
    );
    assert_eq!(shell.open_panel_width(), Some(328), "the list lives in the Control Center");

    shell.send("PanelEvent", "CcBack", vec![]);
    assert!(!shell.shows("My devices"), "back closes the list");
    assert_eq!(shell.targets().len(), grid, "and brings every tile back");

    shell.send("PanelEvent", "CcOpen", vec![Value::Str("wifi".into())]);
    shell.open("control"); // closes the panel
    shell.open("control");
    assert!(!shell.shows("WLAN Settings …"), "a reopened Control Center shows its tiles");
}

/// Every settings link opens Settings on its start page: one tap closes the
/// panel and calls `shell.activate("settings")` exactly once — app-host raises
/// a running Settings or launches one. The link is the panel's last tap target.
#[test]
fn the_settings_links_open_settings_once_and_close_the_panel() {
    for (panel, link) in [("wifi", "Network Settings …"), ("sound", "Sound Settings …")] {
        let mut shell = Shell::desktop();
        shell.open(panel);
        assert!(shell.shows(link), "the `{panel}` panel ends in its settings link");
        let (x, y, w, h) = shell
            .targets()
            .into_iter()
            .filter(|t| t.3 < 40 && t.2 > 200)
            .max_by_key(|t| t.1)
            .expect("the link is a tap target");
        shell.tap(x + w / 2, y + h / 2);
        assert_eq!(shell.host.activated, vec!["settings".to_string()], "`{panel}`: one activate");
        assert_eq!(shell.open_panel_width(), None, "`{panel}`: the link closes the panel");
    }
}

/// At mount the shell tells settingsd which profile it is ACTUALLY rendering.
///
/// This is what makes the Ansichtsmodus tile work at all. Login applies the
/// session product's shell config to windowd directly and never writes
/// `ui.shell.mode`, so settingsd can hold `tablet` while the screen shows
/// desktop. The tile writes the opposite of what it SEES — `tablet` —
/// settingsd finds no change, notifies nobody, and windowd never hears: the
/// switch is silently dead in that direction, forever.
///
/// Asserting the live profile first means the tile's write is always a real
/// change. Both profiles are checked, because a sync that only ever wrote one
/// value would fix one direction and leave the other broken.
#[test]
fn the_shell_asserts_its_live_profile_at_mount() {
    for (env, expected) in
        [(FixtureEnv::desktop(), "desktop"), (FixtureEnv::tablet("landscape"), "tablet")]
    {
        let nxir: &'static [u8] = Box::leak(common::compile("desktop-shell").into_boxed_slice());
        let symbols = common::program_symbols(nxir);
        let keys = common::program_i18n_keys(nxir);
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let mut view = View::mount(nxir, &nexus_theme_tokens::BaseTokens, &env, &locale)
            .expect("the shell mounts");
        let mut host = SettingsSpy::default();
        view.run_initial_effects(&nexus_theme_tokens::BaseTokens, &env, &locale, &mut host)
            .expect("root effects run");
        assert!(
            host.sets.contains(&("ui.shell.mode".to_string(), expected.to_string())),
            "a {expected} shell must assert `ui.shell.mode = {expected}` at mount, got {:?}",
            host.sets
        );
    }
}
