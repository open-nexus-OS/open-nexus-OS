// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The lock screen's bar shows the network from a status-only right (TASK-0139 P3): the cable
//! when a cable interface has a link, the WiFi glyph when the radio has one, the struck-through
//! glyph otherwise — before the stack spoke, when it refuses, and when every link is down. The
//! record is the one app-host builds for a STATUS session (`net_record.rs::of_status`): index,
//! medium, state and link, every address field empty, the interface with a link first. What is
//! pinned: the glyph follows `NetEvent::Changed` alone (no service is asked), the login is
//! untouched by it, and the greeter declares the status right and never the full one.
//!
//! An icon's name does not survive lowering (`icon_symbols.rs`), so the glyph is told apart by
//! its painted shape and colour; which name sits in which branch is read from the source.

mod common;

use common::wlan::record;
use nexus_dsl_runtime::{EffectHost, FixtureEnv, IdentityLocale, Value, View};

/// Answers the login's questions and keeps every call by name.
struct Host {
    symbols: Vec<String>,
    calls: Vec<String>,
}

impl EffectHost for Host {
    fn call(&mut self, svc: &str, method: &str, _args: &[Value]) -> Result<Value, u32> {
        self.calls.push(format!("{svc}.{method}"));
        let text = |s: &str| Value::Str(s.to_string());
        match (svc, method) {
            ("session", "users") => {
                let ada = record(&self.symbols, &[("id", text("ada")), ("label", text("Ada"))]);
                Ok(Value::List(vec![ada]))
            }
            ("session", "active") => Ok(text("ada")),
            _ => Err(u32::MAX),
        }
    }
}

struct Greeter<'p> {
    view: View<'p>,
    host: Host,
    device: FixtureEnv,
    keys: Vec<u32>,
}

/// One interface as a status session reports it.
#[derive(Clone, Copy)]
struct Iface {
    index: i64,
    medium: &'static str,
    status: &'static str,
    link: bool,
}

const CABLE_UP: Iface = Iface { index: 0, medium: "ethernet", status: "bound", link: true };
const CABLE_OUT: Iface = Iface { index: 0, medium: "ethernet", status: "down", link: false };
const RADIO_UP: Iface = Iface { index: 1, medium: "wlan", status: "bound", link: true };
const RADIO_IDLE: Iface = Iface { index: 1, medium: "wlan", status: "down", link: false };

impl Greeter<'_> {
    /// `NetEvent::Changed(rows)` in the host's record shape: every field of `NetIface`, the
    /// ones a status session never fills empty.
    fn hears(&mut self, rows: &[Iface]) {
        let text = |s: &str| Value::Str(s.to_string());
        let rows = rows.iter().map(|iface| {
            record(
                &self.host.symbols,
                &[
                    ("index", Value::Int(iface.index)),
                    ("medium", text(iface.medium)),
                    ("enabled", Value::Bool(true)),
                    ("status", text(iface.status)),
                    ("link", Value::Bool(iface.link)),
                    ("speed", text("")),
                    ("address", text("")),
                    ("gateway", text("")),
                    ("dns", text("")),
                    ("source", text("")),
                    ("leaseUntil", text("")),
                    ("mac", text("")),
                ],
            )
        });
        let payload = vec![Value::List(rows.collect())];
        let symbols = self.host.symbols.clone();
        common::dispatch_with_keys(
            &mut self.view,
            &self.device,
            &mut self.host,
            &symbols,
            &self.keys,
            "NetEvent",
            "Changed",
            payload,
        );
    }

    /// The bar's glyphs from left to right, each as its painted shape and colours: the bell,
    /// the network, the speaker, the battery.
    fn glyphs(&self) -> Vec<String> {
        use nexus_layout_types::ShapeKind;
        let mut glyphs: Vec<(i32, String)> = common::layout_boxes(&self.view)
            .iter()
            .filter(|b| b.rect.y.as_i32() + b.rect.height.as_i32() <= 36)
            .filter(|b| b.rect.width.as_i32() == 13 && b.visual.shape != ShapeKind::Rect)
            .map(|b| (b.rect.x.as_i32(), format!("{:?}", b.visual)))
            .collect();
        glyphs.sort_by_key(|(x, _)| *x);
        glyphs.into_iter().map(|(_, glyph)| glyph).collect()
    }

    fn net_glyph(&self) -> String {
        let glyphs = self.glyphs();
        assert_eq!(glyphs.len(), 4, "the bell, the network, the speaker, the battery");
        glyphs[1].clone()
    }
}

fn greeter(run: impl FnOnce(&mut Greeter<'_>)) {
    let nxir = common::compile("greeter");
    let device = FixtureEnv::desktop();
    let symbols = common::program_symbols(&nxir);
    let keys = common::program_i18n_keys(&nxir);
    let tokens = nexus_theme_tokens::BaseTokens;
    let mut host = Host { symbols: symbols.clone(), calls: Vec::new() };
    let view = {
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let mut view = View::mount(&nxir, &tokens, &device, &locale).expect("mounts");
        view.run_initial_effects(&tokens, &device, &locale, &mut host).expect("effects");
        view
    };
    run(&mut Greeter { view, host, device, keys });
}

/// The three glyphs are three different drawings, and each state has the one the rule names.
#[test]
fn the_bar_draws_cable_wifi_or_no_network_by_the_link() {
    greeter(|g| {
        let rest = |g: &Greeter<'_>| {
            let glyphs = g.glyphs();
            [glyphs[0].clone(), glyphs[2].clone(), glyphs[3].clone()]
        };
        let (none, fixed) = (g.net_glyph(), rest(g));

        g.hears(&[CABLE_UP, RADIO_IDLE]);
        let cable = g.net_glyph();
        g.hears(&[RADIO_UP, CABLE_OUT]);
        let wifi = g.net_glyph();
        assert!(cable != none && wifi != none && cable != wifi, "three states, three glyphs");

        // Both links up: the host leads with the cable, the bar draws the first record.
        g.hears(&[CABLE_UP, RADIO_UP]);
        assert_eq!(g.net_glyph(), cable);
        // A machine with the cable alone, and one with the radio alone.
        g.hears(&[CABLE_UP]);
        assert_eq!(g.net_glyph(), cable);
        g.hears(&[RADIO_UP]);
        assert_eq!(g.net_glyph(), wifi);
        // No link anywhere: the glyph of the start.
        for down in [&[CABLE_OUT, RADIO_IDLE][..], &[CABLE_OUT], &[RADIO_IDLE]] {
            g.hears(down);
            assert_eq!(g.net_glyph(), none, "{} interfaces, no link", down.len());
        }
        // The session ended (the stack went, or gave way): one absent record.
        g.hears(&[CABLE_UP]);
        g.hears(&[Iface { index: 0, medium: "", status: "absent", link: false }]);
        assert_eq!(g.net_glyph(), none);
        assert_eq!(rest(g), fixed, "the other glyphs never move with the network");
    });
}

/// The glyph is written by the push alone, and the login does not depend on it: with no event
/// at all (the stack answers nothing, or refuses the session) the page is the one it was.
#[test]
fn the_network_asks_no_service_and_the_login_stands_without_it() {
    greeter(|g| {
        let at_start = g.host.calls.clone();
        assert!(at_start.iter().all(|call| !call.starts_with("net")), "{at_start:?}");
        let submit = g.view.runtime().event_case("SessionEvent", "Submit");
        assert!(submit.is_some(), "the login is there before any network event");
        g.hears(&[CABLE_UP]);
        g.hears(&[CABLE_OUT]);
        assert_eq!(g.host.calls, at_start, "a network event asks no service");
        let selected = g.view.runtime().field("SessionStore", "selected").cloned();
        assert_eq!(selected, Some(Value::Str("ada".into())), "the login's state is untouched");
    });
}

/// The source's side: the right is the status one, the names sit in their branches, and the
/// greeter's program reads no field a status session could not fill.
#[test]
fn test_reject_greeter_with_the_full_network_right_or_an_address_on_screen() {
    let root = common::app_root("greeter");
    let manifest = std::fs::read_to_string(root.join("manifest.toml")).expect("the manifest");
    let caps = manifest.lines().find(|l| l.starts_with("caps")).expect("its caps");
    assert!(caps.contains("\"nexus.permission.NETWORK_STATUS\""), "{caps}");
    assert!(!caps.contains("\"nexus.permission.NETWORK\""), "never the full right: {caps}");

    let bar = std::fs::read_to_string(root.join("ui/components/bar/LockBar.nx")).expect("bar");
    let at = |needle: &str| bar.find(needle).unwrap_or_else(|| panic!("the bar has {needle}"));
    let (cable, wifi) = (at("e.medium == \"ethernet\""), at("e.medium == \"wlan\""));
    assert!(at("symbol: \"cable\"") > cable && at("symbol: \"cable\"") < wifi);
    assert!(at("symbol: \"wifi\"") > wifi);
    assert_eq!(bar.matches("symbol: \"wifi.slash\"").count(), 2, "no record, and no link");

    let symbols = common::program_symbols(&common::compile("greeter"));
    for field in ["address", "gateway", "dns", "mac", "leaseUntil", "speed"] {
        assert!(!symbols.iter().any(|s| s == field), "the greeter's program reads `{field}`");
    }
}
