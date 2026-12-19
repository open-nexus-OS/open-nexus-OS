// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// The network's state on screen (TASK-0139, ADR-0111): Settings' Ethernet row and page, and
// the shell's connection dropdown. Both are written by ONE host-raised event,
// `NetEvent::Changed(List<NetIface>)` — the stack's link and lease events, pushed — and by
// nothing else. So what is pinned here: nothing is shown before the stack spoke, the record's
// fields land where the page says they do, a pulled cable says so, and showing any of it asks
// no service (there is no `svc.net.*`; a poll would show up as a call).
//
// The one thing Settings changes is the interface's switch: its tap writes the settings key
// `net.ethernet` and nothing else, the switch moves with the stack's next event, and a
// refused write (the app lacks `net.configure`) is said on the page.
//
// The record is built the way app-host builds it (`probe/net.rs::net_value`): only the
// symbols the program interned, sorted by symbol id. Values are synthetic — documentation
// networks (RFC 5737) and a locally administered hardware address.

mod common;

use nexus_dsl_runtime::{FixtureEnv, IdentityLocale, Value, View};

/// The host's refusal of a call the app has no capability for (app-host `ERR_SVC_DENIED`).
const DENIED: u32 = 4;

/// Counts every service call and answers with an empty list (the shell's root effects bind
/// collections). A `settings.set` is kept as `(key, value)`; with `refuse` it is denied.
#[derive(Default)]
struct CountingHost {
    calls: usize,
    writes: Vec<(String, String)>,
    refuse: bool,
}

impl nexus_dsl_runtime::EffectHost for CountingHost {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        self.calls += 1;
        if let ("settings", "set", [Value::Str(key), Value::Str(value)]) = (svc, method, args) {
            self.writes.push((key.clone(), value.clone()));
            return if self.refuse { Err(DENIED) } else { Ok(Value::Bool(true)) };
        }
        Ok(Value::List(Vec::new()))
    }
}

struct App {
    view: View<'static>,
    device: FixtureEnv,
    symbols: Vec<String>,
    keys: Vec<u32>,
    host: CountingHost,
}

/// What the stack reports, as the host formats it.
#[derive(Clone)]
struct Iface {
    medium: &'static str,
    status: &'static str,
    link: bool,
    speed: &'static str,
    address: &'static str,
    gateway: &'static str,
    dns: &'static str,
    source: &'static str,
    lease_until: &'static str,
}

const BOUND: Iface = Iface {
    medium: "ethernet",
    status: "bound",
    link: true,
    speed: "1000 Mbit/s",
    address: "192.0.2.10/24",
    gateway: "192.0.2.1",
    dns: "192.0.2.53, 198.51.100.53",
    source: "dhcp",
    lease_until: "14:05",
};

const NO_CABLE: Iface = Iface {
    medium: "ethernet",
    status: "down",
    link: false,
    speed: "",
    address: "",
    gateway: "",
    dns: "",
    source: "",
    lease_until: "",
};

const HARDWARE: &str = "02:00:00:00:00:01";

impl App {
    fn new(app: &str, device: FixtureEnv) -> Self {
        let nxir: &'static [u8] = Box::leak(common::compile(app).into_boxed_slice());
        let symbols = common::program_symbols(nxir);
        let keys = common::program_i18n_keys(nxir);
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let view = View::mount(nxir, &nexus_theme_tokens::BaseTokens, &device, &locale)
            .unwrap_or_else(|e| panic!("{app} mounts: {e:?}"));
        Self { view, device, symbols, keys, host: CountingHost::default() }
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

    /// `NetEvent::Changed([iface])` in the host's record shape.
    fn hears(&mut self, iface: &Iface) {
        let text = |s: &str| Value::Str(s.to_string());
        let mut fields: Vec<(u32, Value)> = Vec::new();
        for (name, value) in [
            ("index", Value::Int(0)),
            ("medium", text(iface.medium)),
            ("enabled", Value::Bool(iface.status != "off")),
            ("status", text(iface.status)),
            ("link", Value::Bool(iface.link)),
            ("speed", text(iface.speed)),
            ("address", text(iface.address)),
            ("gateway", text(iface.gateway)),
            ("dns", text(iface.dns)),
            ("source", text(iface.source)),
            ("leaseUntil", text(iface.lease_until)),
            ("mac", text(if iface.status == "absent" { "" } else { HARDWARE })),
        ] {
            if let Some(sym) = self.symbols.iter().position(|s| s == name) {
                fields.push((sym as u32, value));
            }
        }
        fields.sort_by_key(|(sym, _)| *sym);
        self.send("NetEvent", "Changed", vec![Value::List(vec![Value::Record(fields)])]);
    }

    fn texts(&self) -> Vec<String> {
        common::scene_texts(&self.view)
    }

    fn shows(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t == needle)
    }

    /// Taps the handlers of the content pane's body (right of the rail, below the trail — the
    /// trail goes Back) one after the other until `done`. `false` = no tap got there.
    fn tap_content(&mut self, done: impl Fn(&Self) -> bool) -> bool {
        let boxes = common::layout_boxes(&self.view);
        let ids: Vec<usize> = self.view.handlers().iter().map(|(id, _)| *id).collect();
        for id in ids {
            let Some(b) = boxes.iter().find(|b| b.node_id == id) else { continue };
            if b.rect.width.as_i32() <= 0 || b.rect.y.as_i32() < 110 || b.rect.x.as_i32() < 260 {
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
            if done(self) {
                return true;
            }
        }
        false
    }
}

fn settings() -> App {
    App::new("settings", FixtureEnv::tablet("landscape"))
}

fn shell_with_dropdown() -> App {
    let mut shell = App::new("desktop-shell", FixtureEnv::desktop());
    shell.send("PanelEvent", "SetPanel", vec![Value::Str("wifi".to_string())]);
    shell
}

// ---- Settings ---------------------------------------------------------------------------

/// A machine whose stack never reported an interface shows no Ethernet row: no placeholder
/// that could read as a state.
#[test]
fn settings_shows_no_ethernet_row_before_the_stack_spoke() {
    let h = settings();
    assert!(h.shows("MyHomeIsWhereMyWifiIs"), "the Connections section is the landing page");
    assert!(!h.shows("Ethernet"), "no row before an event: {:?}", h.texts());
}

/// The lease event puts the row at the head of the network group, with the address as its
/// value — and showing it asks no service.
#[test]
fn a_lease_puts_the_ethernet_row_with_its_address_on_the_section() {
    let mut h = settings();
    let before = h.host.calls;
    h.hears(&BOUND);
    assert!(h.shows("Ethernet"), "the row: {:?}", h.texts());
    assert!(h.shows("192.0.2.10/24"), "its value is the address: {:?}", h.texts());
    let texts = h.texts();
    let at = |needle: &str| texts.iter().position(|t| t == needle);
    assert!(at("Ethernet") < at("Data usage"), "the row leads the network group: {texts:?}");
    assert_eq!(h.host.calls, before, "the push is the only mechanism: no service was asked");
    // The hardware address belongs to the sub-page, not to the section list.
    assert!(!h.shows(HARDWARE));
}

/// The sub-page shows what the stack holds: state, address, router, name servers, how the
/// address was given and until when, the link's speed, the hardware address.
#[test]
fn the_ethernet_page_shows_the_lease() {
    let mut h = settings();
    h.hears(&BOUND);
    h.send("NavEvent", "OpenSub", vec![Value::Str("ethernet".to_string())]);
    for needle in [
        "Connected",
        "192.0.2.10/24",
        "192.0.2.1",
        "192.0.2.53, 198.51.100.53",
        "DHCP · until 14:05",
        "1000 Mbit/s",
        HARDWARE,
    ] {
        assert!(h.shows(needle), "the page shows {needle:?}: {:?}", h.texts());
    }
    // The page replaced the section's rows, and the trail names it.
    assert!(!h.shows("MyHomeIsWhereMyWifiIs"));
    assert!(h.texts().iter().filter(|t| *t == "Ethernet").count() >= 2, "row title + crumb");
}

/// Without wall time the lease has no end to name, and a declared address is no lease.
#[test]
fn the_addressing_row_names_only_what_is_known() {
    let mut h = settings();
    h.send("NavEvent", "OpenSub", vec![Value::Str("ethernet".to_string())]);
    h.hears(&Iface { lease_until: "", ..BOUND });
    assert!(h.shows("DHCP") && !h.shows("DHCP · until "), "{:?}", h.texts());
    h.hears(&Iface { source: "declared", lease_until: "", ..BOUND });
    assert!(h.shows("Fixed") && !h.shows("DHCP"), "{:?}", h.texts());
}

/// The cable leaves: the link event alone changes the row and the open page, and the rows
/// of an address that is gone are not drawn.
#[test]
fn a_pulled_cable_says_so_on_the_row_and_on_the_open_page() {
    let mut h = settings();
    h.hears(&BOUND);
    h.hears(&NO_CABLE);
    assert!(h.shows("No cable") && !h.shows("192.0.2.10/24"), "the row: {:?}", h.texts());

    h.send("NavEvent", "OpenSub", vec![Value::Str("ethernet".to_string())]);
    assert!(h.shows("No cable"), "the page: {:?}", h.texts());
    for gone in ["Router", "DNS servers", "Addressing", "Speed", "1000 Mbit/s"] {
        assert!(!h.shows(gone), "{gone:?} has nothing to show: {:?}", h.texts());
    }
    // And back in: the page follows without being reopened.
    h.hears(&BOUND);
    assert!(h.shows("Connected") && h.shows("192.0.2.1"), "{:?}", h.texts());
}

/// Each state of the stack has its word; a state this page does not know shows none.
#[test]
fn every_state_has_its_word() {
    let mut h = settings();
    for (status, word) in [
        ("acquiring", "Getting an address…"),
        ("unverified", "Checking…"),
        ("off", "Off"),
        ("down", "No cable"),
    ] {
        h.hears(&Iface { status, ..NO_CABLE });
        assert!(h.shows(word), "{status}: {:?}", h.texts());
    }
}

/// The stack is gone (or the session gave way): the interface is absent and its row leaves.
/// A wireless interface is not an Ethernet row either.
#[test]
fn an_absent_or_wireless_interface_has_no_ethernet_row() {
    let mut h = settings();
    h.hears(&BOUND);
    h.hears(&Iface { medium: "", status: "absent", ..NO_CABLE });
    assert!(!h.shows("Ethernet"), "{:?}", h.texts());
    h.hears(&Iface { medium: "wlan", ..BOUND });
    assert!(!h.shows("Ethernet"), "{:?}", h.texts());
}

/// The row is the way in: a tap on it opens the sub-page.
#[test]
fn a_tap_on_the_ethernet_row_opens_its_page() {
    let mut h = settings();
    h.hears(&BOUND);
    assert!(
        h.tap_content(|h| h.shows("IP address")),
        "no tap in the content pane opened the Ethernet page: {:?}",
        h.texts()
    );
    assert!(h.host.writes.is_empty(), "opening the page changes nothing");
}

/// The Ethernet page with the stack's record on it.
fn ethernet_page(iface: &Iface) -> App {
    let mut h = settings();
    h.hears(iface);
    h.send("NavEvent", "OpenSub", vec![Value::Str("ethernet".to_string())]);
    h
}

fn write(key: &str, value: &str) -> (String, String) {
    (key.to_string(), value.to_string())
}

/// The switch writes the settings key — the one the stack follows — and nothing else; what
/// it shows is the stack's next event, in both directions.
#[test]
fn the_switch_writes_the_settings_key_and_follows_the_stack() {
    let mut h = ethernet_page(&BOUND);
    assert!(h.tap_content(|h| !h.host.writes.is_empty()), "the switch row takes the tap");
    assert_eq!(h.host.writes, [write("net.ethernet", "off")]);
    // Nothing on screen moved by the tap: the page still shows what the stack holds.
    assert!(h.shows("Connected"), "{:?}", h.texts());

    // The stack followed the key: the record says off, the lease stays on the page.
    h.hears(&Iface { status: "off", ..BOUND });
    assert!(h.shows("Off") && h.shows("192.0.2.10/24"), "{:?}", h.texts());
    h.host.writes.clear();
    assert!(h.tap_content(|h| !h.host.writes.is_empty()), "the switch row takes the tap");
    assert_eq!(h.host.writes, [write("net.ethernet", "on")]);
    assert!(!h.shows("This app may not change the network."));
}

/// An app without `net.configure` is refused by the settings service: the page says so and
/// keeps showing the stack's state; the note leaves with the next accepted write.
#[test]
fn test_reject_a_refused_switch_is_said_and_changes_nothing_on_screen() {
    let mut h = ethernet_page(&BOUND);
    h.host.refuse = true;
    assert!(h.tap_content(|h| !h.host.writes.is_empty()));
    assert!(h.shows("This app may not change the network."), "{:?}", h.texts());
    assert!(h.shows("Connected"), "still the stack's state: {:?}", h.texts());

    h.host.refuse = false;
    h.host.writes.clear();
    assert!(h.tap_content(|h| !h.host.writes.is_empty()));
    assert_eq!(h.host.writes, [write("net.ethernet", "off")], "the stack still says on");
    assert!(!h.shows("This app may not change the network."), "{:?}", h.texts());
}

// ---- the shell's connection dropdown -----------------------------------------------------

/// The dropdown says nothing about a wire the stack never reported.
#[test]
fn the_dropdown_has_no_wired_row_before_the_stack_spoke() {
    let shell = shell_with_dropdown();
    assert!(shell.shows("Available networks"), "the dropdown is open: {:?}", shell.texts());
    assert!(!shell.shows("Ethernet") && !shell.shows("Cable connected"), "{:?}", shell.texts());
}

/// The link event says the cable is in; the lease event says the wire is in use, with its
/// speed and address (design artifacts: TopbarPanels, the Ethernet row) — and nothing is asked.
#[test]
fn the_dropdown_says_cable_connected_from_the_event() {
    let mut shell = shell_with_dropdown();
    let before = shell.host.calls;
    shell.hears(&Iface { status: "acquiring", link: true, ..NO_CABLE });
    assert!(shell.shows("Ethernet") && shell.shows("Cable connected"), "{:?}", shell.texts());
    shell.hears(&BOUND);
    assert!(shell.shows(IN_USE), "{:?}", shell.texts());
    assert!(!shell.shows("Cable connected"), "{:?}", shell.texts());
    assert_eq!(shell.host.calls, before, "no service was asked");
}

/// The Ethernet row of a wire in use: "Connected · speed · address" of `BOUND`.
const IN_USE: &str = "Connected · 1000 Mbit/s · 192.0.2.10/24";

/// Cable out says so; the row stays (the interface is there), the word changes.
#[test]
fn the_dropdown_says_no_cable_when_the_link_left() {
    let mut shell = shell_with_dropdown();
    shell.hears(&BOUND);
    shell.hears(&NO_CABLE);
    assert!(shell.shows("Ethernet") && shell.shows("No cable"), "{:?}", shell.texts());
    assert!(!shell.shows("Cable connected"));
    shell.hears(&Iface { medium: "", status: "absent", ..NO_CABLE });
    assert!(!shell.shows("Ethernet"), "an absent interface has no row: {:?}", shell.texts());
}

/// The event reaches the store while the dropdown is closed: opening it later shows the
/// state that holds, not the one at boot.
#[test]
fn the_dropdown_opened_later_shows_the_state_that_holds() {
    let mut shell = App::new("desktop-shell", FixtureEnv::desktop());
    shell.hears(&BOUND);
    assert!(!shell.shows(IN_USE), "closed: {:?}", shell.texts());
    shell.send("PanelEvent", "SetPanel", vec![Value::Str("wifi".to_string())]);
    assert!(shell.shows(IN_USE), "{:?}", shell.texts());
}
