// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
// Settings over the fake vault, driven as a user drives it: taps, typed text, Enter, Escape. A tap
// lands only on what the window shows, so a test's way is also a way on the device.

use nexus_dsl_runtime::i18n::{parse_payload_container, Catalog, CatalogOverBaked};
use nexus_dsl_runtime::overlay::DismissReason;
use nexus_dsl_runtime::{Answer, FixtureEnv, ResumeAnswer, Ticket, Value, View};
use nexus_layout::LayoutBox;
use nexus_layout_types::{FxPx, LayoutNode, MeasureText};
use nexus_text_baked::PreparedTexts;

use super::common::vault::Vault;
use super::common::{self, wlan};

/// The first Settings window on the lanes' screen (`settings_wlan_lane.rs`): place and size.
pub const LANE_AT: (i32, i32) = (128, 52);
pub const LANE_SIZE: (i32, i32) = (960, 620);
/// Tall enough to hold every page without scrolling.
const TALL: (i32, i32) = (1280, 1400);

/// The stores' fields that hold what was typed.
const TYPED: [(&str, &str); 4] = [
    ("PasswordsStore", "pwSecret"),
    ("LoginStore", "loginOld"),
    ("LoginStore", "loginNew"),
    ("LoginStore", "loginAgain"),
];

/// The fake vault; `hold` keeps back the answers to a password, as a device does while it derives.
pub struct Host {
    pub vault: Vault,
    symbols: Vec<String>,
    pub hold: bool,
    pub held: Vec<(Ticket, Result<Value, u32>)>,
}

impl nexus_dsl_runtime::EffectHost for Host {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        let answer = self.vault.answer(&self.symbols, svc, method, args);
        answer.unwrap_or(Ok(Value::Bool(true)))
    }

    fn begin_call(&mut self, svc: &str, method: &str, args: &[Value]) -> Answer<Value> {
        let answer = self.call(svc, method, args);
        if !self.hold || !matches!(method, "reveal" | "copy" | "setPassword") {
            return Answer::Now(answer);
        }
        let ticket = Ticket(self.held.len() as u64 + 1);
        self.held.push((ticket, answer));
        Answer::Pending(ticket)
    }
}

pub struct App {
    pub view: View<'static>,
    device: FixtureEnv,
    keys: Vec<u32>,
    catalog: Option<Catalog>,
    size: (i32, i32),
    pub host: Host,
}

/// Runs a `View` call with the harness' surroundings.
macro_rules! on_view {
    ($app:expr, $view:ident, $tokens:ident, $device:ident, $locale:ident, $host:ident => $run:expr) => {{
        let App { view: $view, device, keys, catalog, host: $host, .. } = &mut *$app;
        let symbols = $host.symbols.clone();
        let $locale = &CatalogOverBaked { catalog: catalog.as_ref(), symbols: &symbols, keys };
        let ($tokens, $device) = (&nexus_theme_tokens::BaseTokens, &*device);
        $run
    }};
}

pub fn middle(b: &LayoutBox) -> (i32, i32) {
    let r = b.rect;
    (r.x.as_i32() + r.width.as_i32() / 2, r.y.as_i32() + r.height.as_i32() / 2)
}

impl App {
    fn mount(vault: Vault, device: FixtureEnv, size: (i32, i32), tag: Option<&str>) -> Self {
        let bundle = nexus_dsl_core::compile_project_bundle(&common::app_root("settings"));
        let bundle: &'static [u8] = Box::leak(bundle.expect("bundles").into_boxed_slice());
        let (nxir, packs) = parse_payload_container(bundle).expect("a payload container");
        let catalog = tag.map(|tag| {
            let pack = packs.iter().find(|p| p.tag == tag).unwrap_or_else(|| panic!("no {tag}"));
            Catalog::from_indexed_pack(pack.pack).expect("the pack parses")
        });
        let symbols = common::program_symbols(nxir);
        let keys = common::program_i18n_keys(nxir);
        let locale = CatalogOverBaked { catalog: catalog.as_ref(), symbols: &symbols, keys: &keys };
        let view = View::mount(nxir, &nexus_theme_tokens::BaseTokens, &device, &locale)
            .unwrap_or_else(|e| panic!("mounts: {e:?}"));
        let host = Host { vault, symbols, hold: false, held: Vec::new() };
        let mut app = Self { view, device, keys, catalog, size, host };
        let this = &mut app;
        on_view!(this, v, t, d, l, h => v.run_initial_effects(t, d, l, h)).expect("starts");
        app
    }

    /// Settings as it starts, over `vault`.
    pub fn start(vault: Vault) -> Self {
        Self::mount(vault, FixtureEnv::tablet("landscape"), TALL, None)
    }

    /// Settings in the lanes' window, in English or in the language `tag`.
    pub fn lane(vault: Vault, tag: Option<&str>) -> Self {
        Self::mount(vault, common::window_device(LANE_SIZE.0), LANE_SIZE, tag)
    }

    /// The passwords page, opened as the user does.
    pub fn page(vault: Vault) -> Self {
        let mut app = Self::start(vault);
        app.send("WindowEvent", "WinMenuPick", vec![Value::Str("privacy".into())]);
        app.tap_text("Passwords");
        app
    }

    /// The page of a known network that is not the joined one.
    pub fn network(vault: Vault) -> Self {
        let mut app = Self::start(vault);
        app.show_network();
        app
    }

    /// Goes to that page.
    pub fn show_network(&mut self) {
        let radio = wlan::payload(&self.host.symbols, wlan::IDLE, &wlan::STREET);
        self.send("WlanEvent", "RadioChanged", radio);
        let net = [wlan::LIGHTHOUSE.id, wlan::LIGHTHOUSE.name];
        self.send("WlanWishEvent", "WlanShow", net.map(|a| Value::Str(a.into())).to_vec());
    }

    pub fn send(&mut self, event: &str, case: &str, payload: Vec<Value>) {
        let ids = self.view.runtime().event_case(event, case);
        let (e, c) = ids.unwrap_or_else(|| panic!("unknown case {event}::{case}"));
        on_view!(self, v, t, d, l, h => v.dispatch(t, d, l, h, e, c, payload))
            .unwrap_or_else(|err| panic!("{event}::{case}: {err:?}"));
    }

    pub fn texts(&self) -> Vec<String> {
        common::scene_texts(&self.view)
    }

    pub fn shows(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t == needle)
    }

    fn boxes(&self) -> Vec<LayoutBox> {
        nexus_layout::LayoutEngine::new()
            .layout_with_viewport(
                self.view.scene(),
                FxPx::new(self.size.0),
                Some(FxPx::new(self.size.1)),
                &PreparedTexts::of(self.view.scene()),
            )
            .expect("lays out")
            .boxes
    }

    /// The texts whose line is wider than its box (they end in an ellipsis on the screen) or runs
    /// out of what clips it.
    pub fn cut_texts(&self) -> Vec<String> {
        let boxes = self.boxes();
        let mut cut = Vec::new();
        let texts = PreparedTexts::of(self.view.scene());
        for (at, node) in common::numbered(self.view.scene()).into_iter().enumerate() {
            let LayoutNode::Text(text, _) = node else { continue };
            let wide = texts.measure_width(&texts.prepare(&text.content, &text.style));
            let end = |r: nexus_layout_types::Rect| r.x.as_i32() + r.width.as_i32();
            let past = |b: &LayoutBox| b.clip_rect.is_some_and(|clip| end(b.rect) > end(clip));
            let own = boxes.iter().find(|b| b.node_id == at + 1);
            if own.is_some_and(|b| b.rect.width < wide || past(b)) {
                cut.push(text.content.as_str().to_string());
            }
        }
        cut
    }

    /// The middle of the last box whose node `is` the one looked for.
    fn find(&self, is: impl Fn(&LayoutNode) -> bool) -> Option<(i32, i32)> {
        let node = common::numbered(self.view.scene()).iter().rposition(|n| is(n))? + 1;
        let boxes = self.boxes();
        Some(middle(boxes.iter().find(|b| b.node_id == node)?))
    }

    pub fn at(&self, needle: &str) -> (i32, i32) {
        self.find(|n| matches!(n, LayoutNode::Text(t, _) if t.content.as_str() == needle))
            .unwrap_or_else(|| panic!("{needle:?} is not on screen: {:?}", self.texts()))
    }

    pub fn tap(&mut self, (x, y): (i32, i32)) {
        assert!(
            (0..self.size.0).contains(&x) && (0..self.size.1).contains(&y),
            "{x},{y} is outside the window"
        );
        let boxes = self.boxes();
        let (x, y) = (FxPx::new(x), FxPx::new(y));
        on_view!(self, v, t, d, l, h => v.pointer(t, d, l, h, &boxes, "Tap", x, y)).expect("tap");
    }

    pub fn tap_text(&mut self, needle: &str) {
        self.tap(self.at(needle));
    }

    /// The round controls on the row that says `title`, left to right.
    pub fn controls(&self, title: &str) -> Vec<(i32, i32)> {
        let row = self.at(title).1;
        let round = |b: &&LayoutBox| {
            let r = b.rect;
            (r.width.as_i32(), r.height.as_i32()) == (30, 30) && (middle(b).1 - row).abs() < 20
        };
        let mut at: Vec<_> = self.boxes().iter().filter(round).map(middle).collect();
        at.sort_unstable();
        at.dedup();
        at
    }

    pub fn tap_control(&mut self, title: &str, which: usize) {
        let controls = self.controls(title);
        let at = *controls.get(which).unwrap_or_else(|| panic!("{title}: {controls:?}"));
        self.tap(at);
    }

    pub fn field(&self, placeholder: &str) -> Option<(i32, i32)> {
        self.find(|n| match n {
            LayoutNode::TextInput(t, _) => {
                t.placeholder.as_ref().is_some_and(|p| p.as_str() == placeholder)
            }
            _ => false,
        })
    }

    /// Whether a press gives the field the keyboard.
    pub fn focuses(&mut self, placeholder: &str) -> bool {
        let (x, y) =
            self.field(placeholder).unwrap_or_else(|| panic!("no field: {:?}", self.texts()));
        let boxes = self.boxes();
        self.view.focus_text_at(&boxes, FxPx::new(x), FxPx::new(y), &[]).is_some()
    }

    pub fn type_into(&mut self, placeholder: &str, text: &str) {
        assert!(self.focuses(placeholder), "{placeholder} takes the keyboard");
        assert!(self.view.text_focus().is_some_and(|f| f.secure), "{placeholder} is masked");
        on_view!(self, v, t, d, l, h => v.insert_text(t, d, l, h, text)).expect("types");
    }

    pub fn enter(&mut self) {
        on_view!(self, v, t, d, l, h => v.submit_text(t, d, l, h)).expect("submits");
    }

    pub fn escape(&mut self) {
        on_view!(self, v, t, d, l, h => v.dismiss_top(t, d, l, h, DismissReason::Escape))
            .expect("dismisses");
    }

    /// The answers that were kept back arrive.
    pub fn answers_arrive(&mut self) {
        for (ticket, answer) in std::mem::take(&mut self.host.held) {
            let answer = ResumeAnswer::Call(answer);
            on_view!(self, v, t, d, l, h => v.resume(ticket, answer, t, d, l, h)).expect("resumes");
        }
    }

    pub fn calls(&mut self) -> Vec<String> {
        std::mem::take(&mut self.host.vault.calls)
    }

    /// The calls that carry a password or change something.
    pub fn deeds(&mut self) -> Vec<String> {
        let looks = |c: &String| !matches!(c.as_str(), "vault.state" | "vault.list");
        self.calls().into_iter().filter(looks).collect()
    }

    pub fn held(&self, store: &str, field: &str) -> String {
        match self.view.runtime().field(store, field) {
            Some(Value::Str(s)) => s.clone(),
            other => panic!("{store}.{field}: {other:?}"),
        }
    }

    /// Nothing typed is left in any store.
    #[track_caller]
    pub fn holds_no_password(&self) {
        for (store, field) in TYPED {
            assert_eq!(self.held(store, field), "", "{store}.{field}");
        }
    }

    /// Nothing typed and nothing shown is left, on screen or behind it.
    #[track_caller]
    pub fn holds_nothing(&self) {
        self.holds_no_password();
        assert_eq!(self.held("PasswordsStore", "pwShown"), "");
        assert!(!self.shows(common::vault::HARBOUR.secret), "{:?}", self.texts());
    }

    /// The open sheet, "" for none.
    pub fn sheet(&self) -> String {
        self.held("PasswordsStore", "pwSheet") + &self.held("LoginStore", "loginSheet")
    }
}
