// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The greeter asks for the user's password (RFC-0138 part 2, TASK-0107/0108), against the
//! vault the device answers with (`common/vault.rs`): no password — the arrow alone; a password
//! — the field, proved by `svc.session.login`; a wrong one — the failure, the field cleared and
//! the state asked again; a wait — the field disabled and one line with the time, until
//! `VaultEvent::WaitOver`; a damaged record — no field; a vault that does not answer — "again",
//! the field stays. What was typed is in no store field, scene or blob after the answer.

mod common;

use common::vault::{Vault, NOT_IT, PASSWORD};
use common::wlan::record;
use nexus_dsl_runtime::interact::HandlerAction;
use nexus_dsl_runtime::{EffectHost, FixtureEnv, IdentityLocale, Value, View};
use nexus_layout_types::{FxPx, LayoutNode};

struct Host {
    vault: Vault,
    symbols: Vec<String>,
}

impl EffectHost for Host {
    fn call(&mut self, svc: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        if let Some(answer) = self.vault.answer(&self.symbols, svc, method, args) {
            return answer;
        }
        let user = |id: &str, label: &str| {
            record(
                &self.symbols,
                &[("id", Value::Str(id.into())), ("label", Value::Str(label.into()))],
            )
        };
        match (svc, method) {
            ("session", "users") => Ok(Value::List(vec![user("ada", "Ada"), user("bob", "Bob")])),
            ("session", "active") => Ok(Value::Str("ada".into())),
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

impl Greeter<'_> {
    fn dispatch(&mut self, event: &str, case: &str, payload: Vec<Value>) {
        let symbols = self.host.symbols.clone();
        common::dispatch_with_keys(
            &mut self.view,
            &self.device,
            &mut self.host,
            &symbols,
            &self.keys,
            event,
            case,
            payload,
        );
    }

    fn submit(&mut self) {
        self.dispatch("SessionEvent", "Submit", Vec::new());
    }

    /// Types into the password field, as the keyboard does: focus by its box, then the text.
    fn type_password(&mut self, text: &str) {
        let boxes = common::layout_boxes(&self.view);
        let field = self.field_box().expect("a password field that takes text");
        let rect = boxes.iter().find(|b| b.node_id == field).expect("the field's box").rect;
        let (x, y) = (rect.x.0 + rect.width.0 / 2, rect.y.0 + rect.height.0 / 2);
        let focus = self.view.focus_text_at(&boxes, FxPx::new(x), FxPx::new(y), &[]);
        assert!(focus.is_some_and(|f| f.secure), "the focused field is a password field");
        let locale = IdentityLocale { symbols: &self.host.symbols.clone(), keys: &self.keys };
        let tokens = nexus_theme_tokens::BaseTokens;
        self.view.insert_text(&tokens, &self.device, &locale, &mut self.host, text).expect("types");
    }

    /// Enter in the focused field.
    fn enter(&mut self) {
        let locale = IdentityLocale { symbols: &self.host.symbols.clone(), keys: &self.keys };
        let tokens = nexus_theme_tokens::BaseTokens;
        self.view.submit_text(&tokens, &self.device, &locale, &mut self.host).expect("submits");
    }

    /// The box of the field that takes text (a disabled field has no handler).
    fn field_box(&self) -> Option<usize> {
        let bind = |h: &HandlerAction| matches!(h, HandlerAction::Bind { .. });
        self.view.handlers().iter().find(|(_, h)| bind(&h.action)).map(|(id, _)| *id)
    }

    /// Whether the scene has a password field at all, enabled or not.
    fn shows_field(&self) -> bool {
        common::numbered(self.view.scene()).iter().any(|n| matches!(n, LayoutNode::TextInput(..)))
    }

    /// Whether something on the page submits the login.
    fn can_submit(&self) -> bool {
        let submit = self.view.runtime().event_case("SessionEvent", "Submit");
        self.view.handlers().iter().any(|(_, h)| {
            matches!(&h.action, HandlerAction::Dispatch { event, case, .. }
                if Some((*event, *case)) == submit)
        })
    }

    fn says(&self, part: &str) -> bool {
        common::scene_texts(&self.view).iter().any(|text| text.contains(part))
    }

    fn secret(&self) -> Value {
        self.view.runtime().field("SessionStore", "secret").cloned().expect("the secret field")
    }

    fn calls(&self) -> Vec<&str> {
        self.host.vault.calls.iter().map(String::as_str).collect()
    }

    /// Whether `word` is in anything the page keeps or shows.
    fn keeps(&self, word: &str) -> bool {
        let blob = self.view.runtime().persist_snapshot().unwrap_or_default();
        let stores = format!("{:?}", self.view.runtime().store_snapshot());
        let scene = format!("{:?}", self.view.scene());
        let has = |bytes: &[u8]| bytes.windows(word.len()).any(|w| w == word.as_bytes());
        has(&blob) || has(stores.as_bytes()) || has(scene.as_bytes())
    }
}

/// The greeter at its first frame: mounted, `Load` run against `vault`.
fn greeter(vault: Vault, run: impl FnOnce(&mut Greeter<'_>)) {
    let nxir = common::compile("greeter");
    let device = FixtureEnv::desktop();
    let symbols = common::program_symbols(&nxir);
    let keys = common::program_i18n_keys(&nxir);
    let tokens = nexus_theme_tokens::BaseTokens;
    let mut host = Host { vault, symbols: symbols.clone() };
    let view = {
        let locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let mut view = View::mount(&nxir, &tokens, &device, &locale).expect("mounts");
        view.run_initial_effects(&tokens, &device, &locale, &mut host).expect("effects");
        view
    };
    run(&mut Greeter { view, host, device, keys });
}

#[test]
fn a_user_without_a_password_has_the_arrow_alone() {
    greeter(Vault::new(), |g| {
        // The start asks and never logs in: an effect nothing dispatches runs by itself at mount,
        // and `Submit` must not be one. (`WaitOver` is: it asks the state once more.)
        assert!(!g.calls().is_empty(), "the state of the user sessiond named");
        assert!(g.calls().iter().all(|call| *call == "vault.state ada"), "{:?}", g.calls());
        assert_eq!(g.host.vault.session, None, "nobody is logged in without a tap");
        assert!(!g.shows_field(), "no password: no field");
        assert!(g.can_submit(), "the arrow logs in");
        g.submit();
        assert_eq!(g.host.vault.session.as_deref(), Some("ada"));
        assert_eq!(g.calls().last(), Some(&"session.login ada -"));
    });
}

#[test]
fn the_right_password_starts_the_session_and_is_kept_nowhere() {
    greeter(Vault::with_password(), |g| {
        assert!(g.shows_field() && g.field_box().is_some(), "a password: the field");
        g.type_password(PASSWORD);
        assert_eq!(g.secret(), Value::Str(PASSWORD.into()));
        g.submit();
        assert_eq!(g.host.vault.session.as_deref(), Some("ada"));
        assert_eq!(g.calls().last(), Some(&"session.login ada ***"));
        assert_eq!(g.secret(), Value::Str(String::new()), "cleared with the answer");
        assert!(!g.keeps(PASSWORD), "the password is in no field, blob or scene");
    });
}

#[test]
fn test_reject_a_wrong_password_clears_the_field_and_asks_the_state_again() {
    greeter(Vault::with_password(), |g| {
        g.host.vault.calls.clear();
        g.type_password(NOT_IT);
        assert!(!format!("{:?}", g.view.scene()).contains(NOT_IT), "the scene carries bullets");
        g.submit();
        assert_eq!(g.host.vault.session, None);
        assert!(
            g.says("Wrong password"),
            "the failure is said: {:?}",
            common::scene_texts(&g.view)
        );
        assert_eq!(g.secret(), Value::Str(String::new()));
        assert!(!g.keeps(NOT_IT), "a wrong password is kept nowhere either");
        assert_eq!(
            g.calls(),
            ["session.login ada ***", "vault.state ada"],
            "after a failure the state is asked again"
        );
        assert!(g.field_box().is_some() && g.can_submit(), "four more are free");
    });
}

#[test]
fn test_reject_an_attempt_during_the_wait_until_the_host_says_it_is_over() {
    greeter(Vault::with_password(), |g| {
        for _ in 0..5 {
            g.type_password(NOT_IT);
            g.submit();
        }
        assert!(g.shows_field(), "the field is still there");
        assert!(g.field_box().is_none(), "and takes no text");
        assert!(!g.can_submit(), "nothing submits while the vault takes no attempt");
        assert!(g.says("30 seconds"), "the wait as the vault named it");
        let asked = g.calls().len();

        // Minutes from two minutes on; the line is not counted down, the host asks nothing.
        g.host.vault.wait = 240;
        g.dispatch("SessionEvent", "Pick", vec![Value::Str("ada".into())]);
        assert!(g.says("4 minutes"), "{:?}", common::scene_texts(&g.view));
        assert_eq!(g.calls().len(), asked + 1, "one question per pick, none on a clock");

        g.host.vault.rest();
        g.dispatch("VaultEvent", "WaitOver", Vec::new());
        assert_eq!(g.calls().last(), Some(&"vault.state ada"), "the wait's end asks the state");
        assert!(g.field_box().is_some() && g.can_submit(), "the field is back");
        assert!(!g.says("minutes") && !g.says("seconds"));
        g.type_password(PASSWORD);
        g.submit();
        assert_eq!(g.host.vault.session.as_deref(), Some("ada"));
    });
}

#[test]
fn test_reject_login_with_a_damaged_record_shows_no_field() {
    let mut vault = Vault::with_password();
    vault.damaged = true;
    greeter(vault, |g| {
        assert!(!g.shows_field(), "nothing to type into");
        assert!(!g.can_submit());
        assert!(g.says("damaged"), "{:?}", common::scene_texts(&g.view));
    });
}

#[test]
fn a_vault_that_does_not_answer_asks_to_type_again_and_keeps_the_field() {
    greeter(Vault::with_password(), |g| {
        g.host.vault.gone = true;
        g.type_password(PASSWORD);
        g.submit();
        assert_eq!(g.host.vault.session, None, "nobody logs in without the vault's word");
        assert!(g.says("enter it again"), "{:?}", common::scene_texts(&g.view));
        assert!(!g.says("Wrong password"), "it was not the password's fault");
        assert!(g.field_box().is_some(), "the field stays");
        assert_eq!(g.secret(), Value::Str(String::new()));
        g.host.vault.gone = false;
        g.type_password(PASSWORD);
        g.submit();
        assert_eq!(g.host.vault.session.as_deref(), Some("ada"));
    });
}

#[test]
fn a_pick_asks_the_picked_users_state() {
    greeter(Vault::with_password(), |g| {
        g.type_password(NOT_IT);
        g.dispatch("SessionEvent", "Pick", vec![Value::Str("bob".into())]);
        assert_eq!(g.calls().last(), Some(&"vault.state bob"));
        assert_eq!(g.secret(), Value::Str(String::new()), "what was typed for another is gone");
        assert!(!g.keeps(NOT_IT));
    });
}

#[test]
fn a_stale_state_still_logs_a_user_without_a_password_in() {
    greeter(Vault::with_password(), |g| {
        // The password was removed after the page asked: the field is still shown.
        g.host.vault.password = None;
        g.type_password(NOT_IT);
        g.submit();
        assert_eq!(g.host.vault.session.as_deref(), Some("ada"));
    });
}

#[test]
fn the_greeter_declares_the_vault_permission_and_no_persisted_secret() {
    let manifest = std::fs::read_to_string(common::app_root("greeter").join("manifest.toml"))
        .expect("the manifest");
    assert!(manifest.contains("\"nexus.permission.VAULT\""), "svc.vault needs its permission");
    let store = common::app_root("greeter").join("ui/composables/session.store.nx");
    let store = std::fs::read_to_string(store).expect("the store");
    let persisted =
        store.lines().any(|l| !l.trim_start().starts_with("//") && l.contains("@persist"));
    assert!(!persisted, "the greeter persists nothing");
}

/// The arrow is one square target in the middle of the login column's width without a password,
/// and at the capsule's end with one. The lanes' injector finds the login by that square.
#[test]
fn the_arrow_is_one_square_target() {
    for (vault, centred) in [(Vault::new(), true), (Vault::with_password(), false)] {
        greeter(vault, |g| {
            let boxes = common::layout_boxes(&g.view);
            let submit = g.view.runtime().event_case("SessionEvent", "Submit");
            let tap = g.host.symbols.iter().position(|s| s == "Tap").expect("Tap") as u32;
            let at: Vec<_> = g
                .view
                .handlers()
                .iter()
                .filter(|(_, h)| {
                    h.trigger == tap
                        && matches!(&h.action, HandlerAction::Dispatch { event, case, .. }
                            if Some((*event, *case)) == submit)
                })
                .filter_map(|(id, _)| boxes.iter().find(|b| b.node_id == *id))
                .map(|b| (b.rect.x.0, b.rect.y.0, b.rect.width.0, b.rect.height.0))
                .collect();
            let [(x, _, w, h)] = at[..] else { panic!("one target: {at:?}") };
            assert_eq!(w, h, "a square: {at:?}");
            let middle = boxes[0].rect.width.0 / 2;
            assert_eq!((x + w / 2 - middle).abs() <= 1, centred, "{at:?} middle={middle}");
        });
    }
}

/// The field has the keyboard from the start, and Enter in it logs in as the arrow does: the
/// lanes' injector and a person both type at once.
#[test]
fn the_password_is_typed_at_once_and_enter_logs_in() {
    greeter(Vault::with_password(), |g| {
        let (x, y) = common::inject_point("greeter_field");
        let boxes = common::layout_boxes(&g.view);
        let field = g.field_box().and_then(|id| boxes.iter().find(|b| b.node_id == id));
        let rect = field.expect("the field's box").rect;
        assert!(
            (rect.x.0..rect.x.0 + rect.width.0).contains(&x)
                && (rect.y.0..rect.y.0 + rect.height.0).contains(&y),
            "the lane's point is on the field: {rect:?}"
        );
        assert_eq!(g.view.autofocus_box(), g.field_box(), "typed without a press");
        g.type_password(PASSWORD);
        g.enter();
        assert_eq!(g.host.vault.session.as_deref(), Some("ada"));
        assert_eq!(g.calls().last(), Some(&"session.login ada ***"));
    });
}
