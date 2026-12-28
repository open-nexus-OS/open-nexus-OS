// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// WiFi on screen (TASK-0378, RFC-0136): Settings' row, list and network page, the shell's network
// panel, its glyph and the Control Center's tile. All of them are written by ONE host-raised event,
// `WlanEvent::RadioChanged`, beside the stack's `NetEvent`; what the user wants leaves through
// `svc.wlan.*` and the settings key `net.wlan`. Pinned here: each surface shows the record and
// nothing before it came; a tap asks for exactly what the network needs; nothing on screen moves
// before the radio said so; a passphrase leaves the store once it was taken or the page was left.
//
// The networks and addresses are made up (RFC 5737).

mod common;

use common::vault::Vault;
use common::wlan::{self, Net, Radio, ABSENT, HARBOUR, IDLE, JOINED, OFF, STREET};
use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, Value, View};
use nexus_layout_types::{FxPx, LayoutNode};

const ADDRESS: &str = "198.51.100.20/24";
/// Eight characters, the fewest a passphrase has.
const PASSPHRASE: &str = "seagulls";

/// Notes every wish and answers it with `answer`; a network's page asks the vault for its item; the
/// shell's root effects get an empty list.
struct Host {
    wishes: Vec<String>,
    answer: Result<bool, u32>,
    vault: Vault,
    symbols: Vec<String>,
}

impl nexus_dsl_runtime::EffectHost for Host {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        if let Some(answer) = self.vault.answer(&self.symbols, svc, method, args) {
            return answer;
        }
        let wish = svc == "wlan" || (svc == "settings" && args[0] == Value::Str("net.wlan".into()));
        if !wish {
            return Ok(Value::List(Vec::new()));
        }
        let args = args.iter().map(|a| match a {
            Value::Str(s) => s.clone(),
            other => format!("{other:?}"),
        });
        self.wishes.push(format!("{method} {}", args.collect::<Vec<_>>().join(" ")));
        self.answer.map(Value::Bool)
    }
}

struct App {
    view: View<'static>,
    device: FixtureEnv,
    symbols: Vec<String>,
    keys: Vec<u32>,
    host: Host,
}

impl App {
    fn new(app: &str, device: FixtureEnv) -> Self {
        let nxir: &'static [u8] = Box::leak(common::compile(app).into_boxed_slice());
        let symbols = common::program_symbols(nxir);
        let keys = common::program_i18n_keys(nxir);
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let view = View::mount(nxir, &nexus_theme_tokens::BaseTokens, &device, &locale)
            .unwrap_or_else(|e| panic!("{app} mounts: {e:?}"));
        let host = Host {
            wishes: Vec::new(),
            answer: Ok(true),
            vault: Vault::new(),
            symbols: symbols.clone(),
        };
        Self { view, device, symbols, keys, host }
    }

    fn settings() -> Self {
        Self::new("settings", FixtureEnv::tablet("landscape"))
    }

    fn shell(panel: &str) -> Self {
        let mut shell = Self::new("desktop-shell", FixtureEnv::desktop());
        shell.send("PanelEvent", "SetPanel", &[panel]);
        shell
    }

    /// Settings with the page of `net` open.
    fn page_of(radio: Radio, nets: &[Net], net: Net) -> Self {
        let mut h = Self::settings();
        h.hears(radio, nets);
        h.send("WlanWishEvent", "WlanShow", &[net.id, net.name]);
        h
    }

    fn dispatch(&mut self, event: &str, case: &str, payload: Vec<Value>) {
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

    fn send(&mut self, event: &str, case: &str, args: &[&str]) {
        self.dispatch(event, case, args.iter().map(|a| Value::Str((*a).into())).collect());
    }

    fn hears(&mut self, radio: Radio, nets: &[Net]) {
        let payload = wlan::payload(&self.symbols, radio, nets);
        self.dispatch("WlanEvent", "RadioChanged", payload);
    }

    fn has_address(&mut self, address: &str) {
        let iface = wlan::iface(&self.symbols, address);
        self.dispatch("NetEvent", "Changed", vec![Value::List(vec![iface])]);
    }

    fn texts(&self) -> Vec<String> {
        common::scene_texts(&self.view)
    }

    fn shows(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t == needle)
    }

    /// The boxes on a surface tall enough to hold every page without scrolling.
    fn boxes(&self) -> Vec<nexus_layout::LayoutBox> {
        nexus_layout::LayoutEngine::new()
            .layout_with_viewport(
                self.view.scene(),
                FxPx::new(1280),
                Some(FxPx::new(1400)),
                &nexus_text_baked::PreparedTexts::of(self.view.scene()),
            )
            .expect("lays out")
            .boxes
    }

    /// The point in the last box whose node `is` the one looked for.
    fn find(&self, is: impl Fn(&LayoutNode) -> bool) -> Option<(i32, i32)> {
        let node = common::numbered(self.view.scene()).iter().rposition(|n| is(n))? + 1;
        let boxes = self.boxes();
        let r = boxes.iter().find(|b| b.node_id == node)?.rect;
        Some((r.x.as_i32() + 2, r.y.as_i32() + r.height.as_i32() / 2))
    }

    /// Where the last text `needle` stands (a network's name is on its list row last).
    fn at(&self, needle: &str) -> (i32, i32) {
        self.find(|n| matches!(n, LayoutNode::Text(t, _) if t.content.as_str() == needle))
            .unwrap_or_else(|| panic!("{needle:?} is not on screen: {:?}", self.texts()))
    }

    fn tap(&mut self, (x, y): (i32, i32)) {
        let boxes = self.boxes();
        let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
        self.view
            .pointer(
                &nexus_theme_tokens::BaseTokens,
                &self.device,
                &locale,
                &mut self.host,
                &boxes,
                "Tap",
                FxPx::new(x),
                FxPx::new(y),
            )
            .expect("pointer");
    }

    fn tap_text(&mut self, needle: &str) {
        self.tap(self.at(needle));
    }

    /// The passphrase field, when the page asks for one.
    fn field(&self) -> Option<(i32, i32)> {
        self.find(|n| match n {
            LayoutNode::TextInput(t, _) => {
                t.placeholder.as_ref().is_some_and(|p| p.as_str() == "Password")
            }
            _ => false,
        })
    }

    /// Focuses the field with a press, as the user does, and types.
    fn type_secret(&mut self, text: &str) {
        let (x, y) = self.field().unwrap_or_else(|| panic!("no field: {:?}", self.texts()));
        let boxes = self.boxes();
        self.view.focus_text_at(&boxes, FxPx::new(x + 20), FxPx::new(y), &[]).expect("focus");
        let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
        let tokens = &nexus_theme_tokens::BaseTokens;
        self.view.insert_text(tokens, &self.device, &locale, &mut self.host, text).expect("types");
    }

    /// Enter in the focused field.
    fn enter(&mut self) {
        let locale = IdentityLocale { symbols: &self.symbols, keys: &self.keys };
        let tokens = &nexus_theme_tokens::BaseTokens;
        self.view.submit_text(tokens, &self.device, &locale, &mut self.host).expect("submits");
    }

    /// What the store holds of the passphrase.
    fn secret(&self) -> String {
        let found = ["WlanStore", "ConnStore"]
            .into_iter()
            .find_map(|store| self.view.runtime().field(store, "wlanSecret").cloned());
        match found {
            Some(Value::Str(s)) => s,
            other => panic!("no such field: {other:?}"),
        }
    }

    fn wished(&mut self) -> Vec<String> {
        std::mem::take(&mut self.host.wishes)
    }
}

// ---- Settings ---------------------------------------------------------------------------

/// A machine whose radio never reported has no WLAN row, and one whose driver went away loses it.
#[test]
fn settings_has_a_row_only_for_a_radio_that_is_there() {
    let mut h = App::settings();
    assert!(!h.shows("Wi-Fi"), "{:?}", h.texts());
    h.hears(JOINED, &STREET);
    assert!(h.shows("Wi-Fi") && h.shows("Harbour"), "the row names it: {:?}", h.texts());
    h.hears(ABSENT, &[]);
    assert!(!h.shows("Wi-Fi") && !h.shows("Harbour"), "{:?}", h.texts());
}

/// The row opens the page and looks around once; its switch is a target of its own that writes the
/// key and moves nothing before the radio did.
#[test]
fn the_row_opens_the_page_and_its_switch_writes_the_key() {
    let mut h = App::settings();
    h.hears(JOINED, &STREET);
    let (x, y) = h.at("Wi-Fi");
    let right = h
        .boxes()
        .iter()
        .filter(|b| b.rect.y.as_i32() < y && b.rect.y.as_i32() + b.rect.height.as_i32() > y)
        .filter(|b| b.rect.x.as_i32() > x + 200 && b.rect.width.as_i32() == 44)
        .map(|b| b.rect.x.as_i32() + 22)
        .max()
        .expect("the switch");
    h.tap((right, y));
    assert_eq!(h.wished(), ["set net.wlan off"]);
    assert!(h.shows("Harbour") && !h.shows("NETWORKS"), "the row stays: {:?}", h.texts());
    h.hears(OFF, &[]);
    h.tap((right, y));
    assert_eq!(h.wished(), ["set net.wlan on"]);

    h.hears(JOINED, &STREET);
    h.tap((x, y));
    assert_eq!(h.wished(), ["scan "]);
    assert!(h.shows("NETWORKS") && h.shows("Lighthouse"), "{:?}", h.texts());
}

/// 0, 1 and 20 networks, a radio that is off, one that is looking.
#[test]
fn the_list_shows_what_is_in_reach() {
    let mut h = App::settings();
    h.hears(IDLE, &[]);
    h.send("NavEvent", "OpenSub", &["wlan"]);
    assert!(h.shows("No networks found"), "{:?}", h.texts());
    h.hears(Radio { status: "scanning", ..IDLE }, &[]);
    assert!(h.shows("Looking for networks…"), "{:?}", h.texts());
    h.hears(JOINED, &[HARBOUR]);
    assert!(h.shows("Connected") && !h.shows("No networks found"), "{:?}", h.texts());

    const IDS: [&str; 20] = [
        "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "22", "23", "24",
        "25", "26", "27", "28", "29",
    ];
    let many = IDS.map(|id| Net { id, name: id, joined: false, known: false, ..HARBOUR });
    h.hears(IDLE, &many);
    assert_eq!(h.texts().iter().filter(|t| *t == "Secured").count(), 20);

    h.hears(OFF, &[]);
    assert!(h.shows("Wi-Fi is off") && !h.shows("NETWORKS"), "{:?}", h.texts());
}

/// A tap asks for what the network needs: a known one is joined, an open one kept, the others and
/// the joined one open their page.
#[test]
fn a_tap_on_a_network_does_what_it_needs() {
    let mut h = App::settings();
    h.hears(JOINED, &STREET);
    h.send("NavEvent", "OpenSub", &["wlan"]);
    h.tap_text("Lighthouse");
    assert_eq!(h.wished(), ["join 02"]);
    h.hears(Radio { status: "joining", name: "", ..JOINED }, &STREET);
    assert!(h.shows("Joining…"), "the one asked for says so: {:?}", h.texts());
    h.hears(JOINED, &STREET);
    h.tap_text("Old Pier");
    assert_eq!(h.wished(), ["save 03 "], "an open one has no passphrase");
    for (name, on_its_page) in [("Gull", "WPA2"), ("Attic", "Not supported"), ("Harbour", "Saved")]
    {
        h.send("NavEvent", "OpenSub", &["wlan"]);
        h.tap_text(name);
        assert!(h.shows(on_its_page) && h.shows("Manage router"), "{name}: {:?}", h.texts());
        assert!(h.wished().is_empty(), "{name}: opening a page asks for nothing");
    }
}

/// Joining a new network is a tap, the passphrase, a tap. The passphrase goes with the call and is
/// gone afterwards.
#[test]
fn a_new_network_is_joined_with_its_passphrase() {
    let mut h = App::settings();
    h.hears(IDLE, &STREET.map(|n| Net { joined: false, ..n }));
    h.send("NavEvent", "OpenSub", &["wlan"]);
    h.tap_text("Gull");
    h.tap_text("Join");
    assert!(h.wished().is_empty(), "nothing to join with yet");
    h.type_secret(PASSPHRASE);
    h.tap_text("Join");
    assert_eq!(h.wished(), [format!("save 04 {PASSPHRASE}")]);
    assert_eq!(h.secret(), "", "the store forgot it");
}

/// What was typed leaves with the page.
#[test]
fn a_typed_passphrase_does_not_outlive_its_page() {
    let mut h = App::page_of(IDLE, &STREET, wlan::GULL);
    h.type_secret(PASSPHRASE);
    assert_eq!(h.secret(), PASSPHRASE);
    h.send("NavEvent", "Back", &[]);
    assert!(h.shows("NETWORKS"), "one level up is the list: {:?}", h.texts());
    assert_eq!(h.secret(), "");
    h.send("NavEvent", "Back", &[]);
    assert!(h.shows("Data usage"), "then the section: {:?}", h.texts());
}

/// A wish that was refused is said in words, and what was typed stays to be put right.
#[test]
fn test_reject_a_refused_wish_is_said_on_the_page() {
    for (code, words) in [
        (1, "Wi-Fi is not available right now."),
        (4, "This app may not change the network."),
        (5, "A Wi-Fi password has 8 to 63 characters."),
        (6, "Too many networks are saved. Remove one first."),
        (7, "Could not apply this setting"),
        (8, "This kind of security is not supported."),
    ] {
        let mut h = App::page_of(IDLE, &STREET, wlan::GULL);
        h.host.answer = Err(code);
        h.type_secret(PASSPHRASE);
        h.tap_text("Join");
        assert!(h.shows(words), "{code}: {:?}", h.texts());
        assert_eq!(h.secret(), PASSPHRASE, "{code}");
    }
    let mut h = App::page_of(IDLE, &STREET, wlan::GULL);
    h.host.answer = Ok(false);
    h.type_secret(PASSPHRASE);
    h.tap_text("Join");
    assert!(h.shows("Holds until the next start only: the password could not be stored."));
}

/// The radio says why an attempt failed; after a wrong passphrase the known network asks for it
/// again.
#[test]
fn a_failed_attempt_says_why() {
    let known = Net { joined: false, ..HARBOUR };
    for (error, words) in [
        ("wrong-key", "The password is wrong."),
        ("not-in-reach", "The network is not in reach."),
        ("refused", "The network refused the connection."),
        ("timeout", "The network does not answer."),
        ("rules", "This channel may not be used in this country."),
        ("unsupported", "This kind of security is not supported."),
    ] {
        let mut h = App::page_of(Radio { status: "failed", error, ..IDLE }, &[known], known);
        assert!(h.shows(words), "{error}: {:?}", h.texts());
        assert_eq!(h.field().is_some(), error == "wrong-key", "{error}");
        if error == "wrong-key" {
            h.type_secret(PASSPHRASE);
        }
        h.tap_text("Join");
        let again =
            if error == "wrong-key" { format!("save 01 {PASSPHRASE}") } else { "join 01".into() };
        assert_eq!(h.wished(), [again], "{error}");
    }
}

/// The joined network's page: its facts, its switch, "More" with the stack's address, its removal.
#[test]
fn the_page_of_the_joined_network_shows_what_the_stack_holds() {
    let mut h = App::page_of(JOINED, &STREET, HARBOUR);
    h.has_address(ADDRESS);
    assert!(h.shows("Connected") && h.shows("WPA2") && h.shows("Saved"), "{:?}", h.texts());
    assert!(!h.shows(ADDRESS) && !h.shows("Join"), "{:?}", h.texts());
    h.tap_text("More");
    for fact in [ADDRESS, "198.51.100.1", "198.51.100.53", "02:00:00:00:00:01", "5 GHz"] {
        assert!(h.shows(fact), "{fact}: {:?}", h.texts());
    }
    // What nothing acts on yet is there and takes no tap.
    for later in ["Manage router", "IP settings", "Proxy", "Metered", "Send device name"] {
        let before = h.texts();
        h.tap_text(later);
        assert_eq!(h.texts(), before, "{later}");
    }
    assert!(h.wished().is_empty());
    h.tap_text("Join automatically");
    assert_eq!(h.wished(), ["auto 01 Bool(false)"]);
    for later in ["QR code", "Share"] {
        h.tap_text(later);
    }
    assert!(h.wished().is_empty());
    h.tap_text("Remove");
    assert_eq!(h.wished(), ["forget 01"]);
}

/// A network that is not kept has nothing to remove and is not joined by itself.
#[test]
fn a_network_that_is_not_kept_has_no_action_bar() {
    let mut h = App::page_of(IDLE, &STREET, wlan::GULL);
    assert!(!h.shows("Remove") && !h.shows("QR code"), "{:?}", h.texts());
    h.tap_text("Join automatically");
    assert!(h.wished().is_empty());
}

/// Two interfaces: the Ethernet page shows the cable's only.
#[test]
fn the_ethernet_page_does_not_show_the_radio() {
    let mut h = App::settings();
    h.has_address(ADDRESS);
    h.send("NavEvent", "OpenSub", &["ethernet"]);
    assert!(!h.shows(ADDRESS), "{:?}", h.texts());
}

// ---- the shell --------------------------------------------------------------------------

/// The panel, the Control Center's tile and its list say the same, from the same event.
#[test]
fn the_shells_surfaces_follow_one_event() {
    for (panel, list) in [("wifi", false), ("control", false), ("control", true)] {
        let mut h = App::shell(panel);
        if list {
            h.send("PanelEvent", "CcOpen", &["wifi"]);
        }
        h.has_address(ADDRESS);
        h.hears(JOINED, &STREET);
        assert!(h.shows("Harbour"), "{panel}: {:?}", h.texts());
        h.hears(Radio { status: "idle", name: "", ..JOINED }, &STREET[1..]);
        assert!(!h.shows("Harbour"), "{panel}: {:?}", h.texts());
        h.hears(OFF, &[]);
        assert!(h.shows("Off") || h.shows("WLAN is off"), "{panel}: {:?}", h.texts());
        assert!(h.wished().is_empty(), "{panel}: showing it asks for nothing");
    }
}

/// Joined is not online yet: the row waits for the address and then shows it.
#[test]
fn the_panel_tells_joined_from_online() {
    let mut h = App::shell("wifi");
    h.hears(JOINED, &[HARBOUR]);
    h.has_address("");
    assert!(h.shows("Connected · getting an address …"), "{:?}", h.texts());
    h.has_address(ADDRESS);
    assert!(h.shows("Connected · 198.51.100.20/24"), "{:?}", h.texts());
    assert!(h.shows("No other network can be heard right now"), "{:?}", h.texts());
}

/// The panel joins as Settings does; its passphrase field opens below the network and folds away.
#[test]
fn the_panel_joins_a_network() {
    let mut h = App::shell("wifi");
    h.hears(JOINED, &STREET);
    h.tap_text("Lighthouse");
    h.tap_text("Old Pier");
    h.tap_text("Attic");
    assert_eq!(h.wished(), ["join 02", "save 03 "], "one of no known kind takes no tap");
    h.tap_text("Search");
    assert_eq!(h.wished(), ["scan "]);

    h.tap_text("Gull");
    h.type_secret(PASSPHRASE);
    h.host.answer = Err(5);
    h.enter();
    assert!(h.shows("A WLAN password has 8 to 63 characters"), "{:?}", h.texts());
    h.host.answer = Ok(true);
    h.enter();
    assert_eq!(h.wished(), [format!("save 04 {PASSPHRASE}"), format!("save 04 {PASSPHRASE}")]);
    assert_eq!(h.secret(), "");

    h.tap_text("Gull");
    h.type_secret(PASSPHRASE);
    h.send("PanelEvent", "SetPanel", &[""]);
    assert_eq!(h.secret(), "", "it leaves with the panel");
}

/// More networks than the card is tall scroll in it: the panel stays on the screen.
#[test]
fn twenty_networks_do_not_outgrow_the_panel() {
    const IDS: [&str; 20] = [
        "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "22", "23", "24",
        "25", "26", "27", "28", "29",
    ];
    let mut h = App::shell("wifi");
    h.has_address(ADDRESS);
    h.hears(JOINED, &IDS.map(|id| Net { id, name: id, joined: false, known: false, ..HARBOUR }));
    let (_, y) = h.at("Network Settings …");
    assert!(y < 700, "the panel ends at {y}");
}

/// Airplane mode switches WLAN off for real and back to what it was; the radio's own switch ends it.
#[test]
fn airplane_mode_takes_wlan_along_and_gives_it_back() {
    for (before, back) in [(JOINED, "set net.wlan on"), (OFF, "set net.wlan off")] {
        let mut h = App::shell("control");
        h.hears(before, &[]);
        h.send("ConnEvent", "ToggleAirplane", &[]);
        assert_eq!(h.wished(), ["set net.wlan off"]);
        h.hears(OFF, &[]);
        h.send("ConnEvent", "ToggleAirplane", &[]);
        assert_eq!(h.wished(), [back]);
    }
}

/// A machine without a radio: no WLAN in the panel, a tile that says so and takes no tap.
#[test]
fn a_machine_without_a_radio_offers_nothing_to_switch() {
    let h = App::shell("wifi");
    assert!(!h.shows("WLAN") && h.shows("No network"), "{:?}", h.texts());
    let mut h = App::shell("control");
    assert!(h.shows("Not available"), "{:?}", h.texts());
    h.tap_text("WLAN");
    assert!(h.wished().is_empty() && !h.shows("WLAN Settings …"), "{:?}", h.texts());
}
