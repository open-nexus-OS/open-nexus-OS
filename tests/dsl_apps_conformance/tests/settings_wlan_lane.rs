// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! TASK-0249 P3 lane targets (`proof-manifest/scenarios/targets.toml`, the `wlan-sim` scenario):
//! the injector joins the simulated radio's network from Settings. The first window of Settings is
//! 960x620 at 128,52 on a 1280x800 screen (three quarters wide, five sixths of the work area high,
//! the cascade's first place). This test is the gate that the row, the network and the passphrase
//! field are still under the lane's points.

mod common;

use common::vault::Vault;
use common::wlan::{self, IDLE, STREET};
use nexus_dsl_runtime::{IdentityLocale, Value, View};
use nexus_layout_types::FxPx;

const WINDOW: (i32, i32, i32, i32) = (128, 52, 960, 620);

/// The asks to the radio, the vault a network's page looks into, and the program's symbols.
struct Host(Vec<String>, Vault, Vec<String>);

impl nexus_dsl_runtime::EffectHost for Host {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        if let Some(answer) = self.1.answer(&self.2, svc, method, args) {
            return answer;
        }
        if svc == "wlan" {
            self.0.push(format!("{method} {args:?}"));
        }
        Ok(Value::Bool(true))
    }
}

/// The first network of the list is what the lane presses: known to none, with a passphrase.
#[test]
fn the_injectors_points_join_the_first_network() {
    let nxir = common::compile("settings");
    let device = common::window_device(WINDOW.2);
    let symbols = common::program_symbols(&nxir);
    let keys = common::program_i18n_keys(&nxir);
    let locale = IdentityLocale { symbols: &symbols, keys: &keys };
    let tokens = &nexus_theme_tokens::BaseTokens;
    let mut view = View::mount(&nxir, tokens, &device, &locale).expect("mounts");
    let mut host = Host(Vec::new(), Vault::new(), symbols.clone());
    let mut nets = STREET.map(|n| wlan::Net { known: false, joined: false, ..n });
    nets.swap(0, 3);
    let payload = wlan::payload(&symbols, IDLE, &nets);
    let event = ("WlanEvent", "RadioChanged");
    common::dispatch_with_keys(
        &mut view, &device, &mut host, &symbols, &keys, event.0, event.1, payload,
    );
    let boxes_of = |view: &View| {
        nexus_layout::LayoutEngine::new()
            .layout_with_viewport(
                view.scene(),
                FxPx::new(WINDOW.2),
                Some(FxPx::new(WINDOW.3)),
                &nexus_text_baked::PreparedTexts::of(view.scene()),
            )
            .expect("lays out")
            .boxes
    };
    let local = |name: &str| {
        let (x, y) = common::inject_point(name);
        (FxPx::new(x - WINDOW.0), FxPx::new(y - WINDOW.1))
    };
    for name in ["settings_wlan_row", "settings_wlan_first"] {
        let boxes = boxes_of(&view);
        let (x, y) = local(name);
        view.pointer(tokens, &device, &locale, &mut host, &boxes, "Tap", x, y).expect("pointer");
    }
    let texts = common::scene_texts(&view);
    assert!(texts.iter().any(|t| t == "Manage router"), "the network's page: {texts:?}");
    assert_eq!(host.0, ["scan []"], "the page looked around, nothing was joined yet");
    assert!(view.autofocus_box().is_some(), "the passphrase is typed without another press");
    let boxes = boxes_of(&view);
    let field = view.autofocus_box().and_then(|id| boxes.iter().find(|b| b.node_id == id));
    let rect = field.expect("laid out").rect;
    assert!(rect.y.0 + rect.height.0 <= WINDOW.3, "the field is on screen: {rect:?}");
}
