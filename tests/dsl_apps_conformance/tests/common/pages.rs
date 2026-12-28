// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Every app's pages and how a user gets to them, over services that answer with made-up data:
// what the tests of a window's width walk (`resize_layout.rs`, `resize_state.rs`).

use super::vault::Vault;
use super::wlan;
use nexus_dsl_ir::ui_ir_capnp::BindValue;
use nexus_dsl_runtime::i18n::{parse_payload_container, Catalog, CatalogOverBaked};
use nexus_dsl_runtime::interact::HandlerAction;
use nexus_dsl_runtime::{EffectHost, FixtureEnv, QueryCall, QueryPage, Value, View};
use nexus_layout::{LayoutBox, LayoutEngine};
use nexus_layout_types::FxPx;
use nexus_text_baked::PreparedTexts;

/// What a step sends beside its name.
#[derive(Clone, Copy)]
pub enum Arg {
    S(&'static str),
    I(i64),
    B(bool),
    /// The networks in reach, the radio joined.
    Radio,
    /// The radio's interface with an address.
    Iface,
    /// A folder's listing.
    Files,
}
use Arg::{Files, Iface, Radio, B, I, S};

pub type Step = (&'static str, &'static str, &'static [Arg]);

/// The services: a vault, a transcript, the shortcut registry, an update; the others do not answer.
pub struct Host {
    vault: Vault,
    pub symbols: Vec<String>,
    /// How often a service was asked.
    pub asked: usize,
}

impl EffectHost for Host {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        self.asked += 1;
        if let Some(answer) = self.vault.answer(&self.symbols, svc, method, args) {
            return answer;
        }
        let record = |fields: &[(&str, Value)]| wlan::record(&self.symbols, fields);
        let user = |id: &str, label: &str| record(&[("id", text(id)), ("label", text(label))]);
        match (svc, method) {
            ("session", "users") => Ok(Value::List(vec![user("ada", "Ada"), user("bob", "Bob")])),
            ("session", "active") => Ok(text("ada")),
            ("shortcuts", "list") => {
                let (Some(Value::Str(category)), Some(Value::Str(locale))) =
                    (args.first(), args.get(1))
                else {
                    return Err(2);
                };
                let rows = shortcuts::listing(category, locale).into_iter().map(|row| {
                    record(&[
                        ("id", text(row.id)),
                        ("keys", Value::Str(row.keys)),
                        ("alt", Value::Str(row.alt)),
                        ("active", Value::Bool(row.active)),
                    ])
                });
                Ok(Value::List(rows.collect()))
            }
            ("updates", "status") => Ok(Value::List(vec![record(&[
                ("slot", text("a")),
                ("pending", text("-")),
                ("tries", text("0")),
                ("committed", text("yes")),
                ("synced", text("yes")),
                ("floor", text("1")),
                ("staged", text("")),
            ])])),
            ("updates", "feed") => Ok(Value::List(vec![text("os-B.nxs")])),
            ("updates", "check") => Ok(Value::Int(1)),
            ("settings", "set") => Ok(Value::Bool(true)),
            _ => Err(0),
        }
    }

    fn query(&mut self, call: &QueryCall) -> Result<QueryPage, u32> {
        self.asked += 1;
        let rows = (0..i64::from(call.limit)).map(|i| {
            let said = match i % 3 {
                0 => format!("message {i}: a line of ordinary length in a chat transcript"),
                1 => format!("{i} ok"),
                _ => format!(
                    "message {i}: a long one. It says more than a bubble holds in one line, so \
                     it is read over several of them, and it ends well after the second."
                ),
            };
            wlan::record(&self.symbols, &[("seq", Value::Int(i)), ("text", Value::Str(said))])
        });
        Ok(QueryPage { rows: Value::List(rows.collect()), next: String::new() })
    }
}

fn text(s: &str) -> Value {
    Value::Str(s.to_string())
}

pub struct App {
    pub view: View<'static>,
    pub device: FixtureEnv,
    keys: Vec<u32>,
    catalog: Option<Catalog>,
    pub host: Host,
}

impl App {
    pub fn open(app: &str, device: FixtureEnv, german: bool) -> Self {
        let bundle = nexus_dsl_core::compile_project_bundle(&super::app_root(app)).expect(app);
        let bundle: &'static [u8] = Box::leak(bundle.into_boxed_slice());
        let (nxir, packs) = parse_payload_container(bundle).unwrap_or((bundle, Vec::new()));
        let catalog = packs
            .iter()
            .find(|pack| german && pack.tag.starts_with("de"))
            .map(|pack| Catalog::from_indexed_pack(pack.pack).expect("the pack parses"));
        let (symbols, keys) = (super::program_symbols(nxir), super::program_i18n_keys(nxir));
        let tokens = nexus_theme_tokens::BaseTokens;
        let locale = CatalogOverBaked { catalog: catalog.as_ref(), symbols: &symbols, keys: &keys };
        let mut view = View::mount(nxir, &tokens, &device, &locale).expect(app);
        let mut host = Host { vault: Vault::with_password(), symbols: symbols.clone(), asked: 0 };
        // An app whose service does not answer in this shape stays as it was mounted.
        let _ = view.run_initial_effects(&tokens, &device, &locale, &mut host);
        Self { view, device, keys, catalog, host }
    }

    pub fn send(&mut self, (event, case, args): Step) {
        let symbols = self.host.symbols.clone();
        let mut payload = Vec::new();
        for arg in args {
            match arg {
                S(s) => payload.push(text(s)),
                I(n) => payload.push(Value::Int(*n)),
                B(on) => payload.push(Value::Bool(*on)),
                Radio => payload = wlan::payload(&symbols, wlan::JOINED, &wlan::STREET),
                Iface => payload.push(Value::List(vec![wlan::iface(&symbols, "198.51.100.7")])),
                Files => payload.push(files(&symbols)),
            }
        }
        self.tell(event, case, payload);
    }

    /// Dispatches `event::case` with `payload`.
    pub fn tell(&mut self, event: &str, case: &str, payload: Vec<Value>) {
        let symbols = self.host.symbols.clone();
        let (e, c) = (self.view.runtime().event_case(event, case))
            .unwrap_or_else(|| panic!("unknown case {event}::{case}"));
        let locale = CatalogOverBaked {
            catalog: self.catalog.as_ref(),
            symbols: &symbols,
            keys: &self.keys,
        };
        self.view
            .dispatch(
                &nexus_theme_tokens::BaseTokens,
                &self.device,
                &locale,
                &mut self.host,
                e,
                c,
                payload,
            )
            .unwrap_or_else(|why| panic!("{event}::{case}: {why:?}"));
    }

    /// The width crossed a size class: the page is emitted for the new one, its state kept (what
    /// app-host's `reemit_for_size_class` does).
    pub fn resize_class(&mut self, device: FixtureEnv) {
        self.device = device;
        let (catalog, symbols) = (self.catalog.as_ref(), &self.host.symbols);
        let locale = CatalogOverBaked { catalog, symbols, keys: &self.keys };
        self.view
            .reemit(&nexus_theme_tokens::BaseTokens, &self.device, &locale)
            .expect("the page emits in another size class");
    }

    /// Types `text` into the page's first text field, `boxes` being the layout on screen. `false`:
    /// the page has none.
    pub fn types(&mut self, boxes: &[LayoutBox], text: &str) -> bool {
        let symbols = self.host.symbols.clone();
        let change = symbols.iter().position(|s| s == "Change").map(|i| i as u32);
        let field = self.view.handlers().iter().find_map(|(id, h)| {
            let written = matches!(h.action, HandlerAction::Bind { value: BindValue::Text, .. });
            let b = boxes.iter().find(|b| b.node_id == *id)?;
            (written && Some(h.trigger) == change).then_some(b.rect)
        });
        let Some(at) = field else { return false };
        let middle = |from: FxPx, len: FxPx| FxPx::new(from.0 + len.0 / 2);
        let (x, y) = (middle(at.x, at.width), middle(at.y, at.height));
        let locale = CatalogOverBaked {
            catalog: self.catalog.as_ref(),
            symbols: &symbols,
            keys: &self.keys,
        };
        let tokens = nexus_theme_tokens::BaseTokens;
        let typed = self.view.text_input(&tokens, &self.device, &locale, boxes, x, y, text);
        typed.expect("typing").is_some()
    }

    pub fn boxes(&self, (w, h): (i32, i32), store: &PreparedTexts) -> Vec<LayoutBox> {
        LayoutEngine::new()
            .layout_with_viewport(self.view.scene(), FxPx::new(w), Some(FxPx::new(h)), store)
            .expect("lays out")
            .boxes
    }
}

/// A folder as `svc.files.list` answers it: short names, long ones, one without a space.
fn files(symbols: &[String]) -> Value {
    let names = [
        "Bilder",
        "notes.txt",
        "Quarterly report, second draft with the comments of everybody.pdf",
        "a_name_without_any_space_that_is_much_longer_than_its_column_0001.tar.gz",
    ];
    let rows = names.iter().map(|name| {
        wlan::record(
            symbols,
            &[
                ("id", text(name)),
                ("name", text(name)),
                ("kind", text(if *name == "Bilder" { "dir" } else { "file" })),
                ("size", Value::Int(120)),
                ("sizeText", text("120 KB")),
                ("icon", text("mime:folder")),
                ("date", text("12.12.2026")),
                ("path", Value::Str(format!("/{name}"))),
                ("picture", text("")),
            ],
        )
    });
    Value::List(rows.collect())
}

/// A page: how to get there from the mounted app.
pub type Page = (&'static str, &'static [Step]);

pub const SECTIONS: &[Page] = &[
    ("connections", &[RADIO, IFACE, nav("NavPick", &[S("connections")])]),
    ("devices", &[nav("NavPick", &[S("devices")])]),
    ("sound", &[nav("NavPick", &[S("sound")])]),
    ("display", &[nav("NavPick", &[S("display")])]),
    ("notif", &[nav("NavPick", &[S("notif")])]),
    ("personal", &[nav("NavPick", &[S("personal")])]),
    ("apps", &[nav("NavPick", &[S("apps")])]),
    ("general", &[nav("NavPick", &[S("general")])]),
    ("accounts", &[nav("NavPick", &[S("accounts")])]),
    ("privacy", &[nav("NavPick", &[S("privacy")])]),
    ("power", &[nav("NavPick", &[S("power")])]),
    ("info", &[nav("NavPick", &[S("info")])]),
    ("overview", &[nav("GoOverview", &[])]),
    ("search", &[nav("SearchMode", &[])]),
    ("appearance", &[nav("NavPick", &[S("personal")]), nav("OpenSub", &[S("appearance")])]),
    ("updates", &[nav("NavPick", &[S("info")]), nav("OpenSub", &[S("updates")])]),
    ("ethernet", &[nav("NavPick", &[S("connections")]), nav("OpenSub", &[S("ethernet")])]),
    ("wlan", &[RADIO, IFACE, ("WlanWishEvent", "WlanOpen", &[])]),
    ("wlan refused", &[RADIO, ("WlanWishEvent", "WlanOpen", &[]), WLAN_REFUSED]),
    ("wlan joined", &[RADIO, IFACE, ("WlanWishEvent", "WlanShow", &[S("01"), S("Harbour")])]),
    ("wlan new", &[RADIO, ("WlanWishEvent", "WlanShow", &[S("04"), S("Gull")])]),
    ("passwords", &[PASSWORDS]),
    ("passwords ask", &[PASSWORDS, PW_ASK]),
    ("passwords wrong", &[PASSWORDS, PW_ASK, ("PasswordsEvent", "PwRefused", &[I(1)])]),
    ("passwords wait", &[PASSWORDS, PW_ASK, ("PasswordsEvent", "PwRefused", &[I(2)])]),
    ("login set", &[PASSWORDS, ("LoginEvent", "LoginAsk", &[S("set")])]),
    ("login change", &[PASSWORDS, ("LoginEvent", "LoginAsk", &[S("change")])]),
    ("login remove", &[PASSWORDS, ("LoginEvent", "LoginAsk", &[S("remove")])]),
    ("picker language", &[("RegionEvent", "OpenPicker", &[S("language")])]),
    ("picker region", &[("RegionEvent", "OpenPicker", &[S("region")])]),
    ("picker layout", &[("RegionEvent", "OpenPicker", &[S("layout")])]),
    ("picker zone", &[("RegionEvent", "OpenPicker", &[S("zone")])]),
    ("picker hourfmt", &[("RegionEvent", "OpenPicker", &[S("hourfmt")])]),
    ("picker margin", &[("RegionEvent", "OpenPicker", &[S("margin")])]),
    ("shortcuts", &[("ShortcutsEvent", "ScOpen", &[])]),
    ("properties", &[PROPS, PROPS_OVER]),
    ("menu", &[win("WinMenu", &[S("more")])]),
    ("menu jump", &[win("WinMenu", &[S("more.jump")])]),
    ("menu app", &[win("WinMenu", &[S("app")])]),
];
const RADIO: Step = ("WlanEvent", "RadioChanged", &[Radio]);
const IFACE: Step = ("NetEvent", "Changed", &[Iface]);
const WLAN_REFUSED: Step = ("WlanWishEvent", "WlanRefused", &[I(1)]);
/// The properties pane in both its places: beside the content, and over it on the compact tier.
const PROPS: Step = win("WinRight", &[B(true)]);
const PROPS_OVER: Step = win("WinRight", &[B(false)]);
const PASSWORDS: Step = ("PasswordsEvent", "PwOpen", &[]);
const PW_ASK: Step = ("PasswordsEvent", "PwAsk", &[S("show"), I(7), S("wlan"), S("Harbour")]);
const LISTED: Step = ("ListingEvent", "FilesLoaded", &[Files]);
const NOTES: Step = ("SelectionEvent", "Pick", &[S("/notes.txt")]);

const fn nav(case: &'static str, args: &'static [Arg]) -> Step {
    ("NavEvent", case, args)
}

const fn win(case: &'static str, args: &'static [Arg]) -> Step {
    ("WindowEvent", case, args)
}

const STASH: &[Page] = &[
    ("list", &[LISTED]),
    ("selected", &[LISTED, NOTES]),
    ("properties", &[LISTED, NOTES, PROPS, PROPS_OVER]),
    ("purge", &[LISTED, NOTES, ("SelectionEvent", "ConfirmPurge", &[])]),
    ("settings", &[LISTED, ("ViewEvent", "SettingsOpen", &[])]),
    ("find", &[LISTED, ("FindEvent", "FindToggle", &[])]),
    ("failed", &[("ListingEvent", "FilesFailed", &[I(2)])]),
    ("menu", &[LISTED, win("WinMenu", &[S("more")])]),
];

pub const CHAT: &[Page] = &[
    ("thread", &[]),
    ("info", &[PROPS, PROPS_OVER]),
    ("menu", &[win("WinMenu", &[S("more")])]),
    ("failed", &[("ChatEvent", "LoadFailed", &[I(1)])]),
];

const IMAGES: &[Page] = &[
    ("empty", &[]),
    ("shown", &[SHOWN]),
    ("properties", &[SHOWN, PROPS, PROPS_OVER]),
    ("picker", &[("DialogEvent", "OpenPicker", &[])]),
    ("about", &[("DialogEvent", "OpenAbout", &[])]),
    ("refused", &[SHOWN, ("PictureEvent", "Refused", &[])]),
];
const SHOWN: Step =
    ("PictureEvent", "Show", &[S("Abendsee.jpg"), S("/Bilder/Abendsee.jpg"), S("1.2 MB")]);

const CALCULATOR: &[Page] = &[("keys", &[]), ("menu", &[win("WinMenu", &[S("more")])])];

const SHELL: &[Page] = &[
    ("desktop", &[]),
    ("launcher", &[panel(&[S("launcher")])]),
    ("control", &[RADIO, panel(&[S("control")])]),
    ("notifications", &[panel(&[S("notifications")])]),
    ("calendar", &[panel(&[S("calendar")])]),
    ("wifi", &[RADIO, panel(&[S("wifi")])]),
    ("sound", &[panel(&[S("sound")])]),
    ("battery", &[panel(&[S("battery")])]),
    ("power", &[("PowerEvent", "PowerAsk", &[])]),
    ("search", &[("SearchEvent", "SearchOpen", &[])]),
];

const fn panel(args: &'static [Arg]) -> Step {
    ("PanelEvent", "SetPanel", args)
}

const GREETER: &[Page] = &[
    ("login", &[]),
    ("refused", &[("SessionEvent", "Pick", &[S("ada")]), GREET_FAILED]),
    ("damaged", &[("SessionEvent", "Pick", &[S("ada")]), ("SessionEvent", "LoginFailed", &[I(4)])]),
];
const GREET_FAILED: Step = ("SessionEvent", "LoginFailed", &[I(1)]);

/// Every app with the sizes it opens with: its own (RFC-0117), else what windowd gives a window on
/// the lanes' 1280x800 screen and on a 1920x1080 one (a wide window shows its sidebar); the shell
/// and the greeter have the screen.
pub const APPS: [(&str, (i32, i32), &[Page]); 12] = [
    ("settings", (960, 620), SECTIONS),
    ("settings", (1440, 814), SECTIONS),
    ("stash", (960, 620), STASH),
    ("stash", (1440, 814), STASH),
    ("chat", (1240, 780), CHAT),
    ("images", (900, 580), IMAGES),
    ("calculator", (340, 600), CALCULATOR),
    ("desktop-shell", (1280, 800), SHELL),
    ("desktop-shell", (1920, 1080), SHELL),
    ("greeter", (1280, 800), GREETER),
    ("greeter", (1920, 1080), GREETER),
    ("ime-ui", (1280, 300), &[("keys", &[])]),
];
