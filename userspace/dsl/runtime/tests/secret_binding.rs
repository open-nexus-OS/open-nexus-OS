// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! RFC-0138 part 2: what was typed into a `secure` field. Its binding is secret for the life of
//! the mount — also while the field shows its text; it has no undo step and no persisted
//! blob; the scene carries bullets; the host gets it as the call's argument and nowhere else.
//! A canary is typed, submitted and then looked for in everything the runtime can hand out.

// reason: test harness — a failed compile/mount step must panic loudly.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use nexus_dsl_runtime::{
    EditCommand, EditResult, EffectHost, FixtureEnv, IdentityLocale, Value, View,
};
use nexus_layout_types::FxPx;

/// Synthetic. Not a word any page, key or symbol of the fixture holds.
const CANARY: &str = "kiebitz-7-auf-der-mole";

const PAGE: &str = r#"Store S {
    secret: Str = "" @persist,
    note: Str = "" @persist,
    shown: Bool = false,
    ok: Bool = false,
    code: Int = 0,
}

Event E {
    Submit,
    Show,
    Done(Bool),
    Failed(Int),
}

reduce E {
    Submit => state.code = 0,
    Show => state.shown = true,
    Done(ok) => {
        state.ok = ok;
        state.secret = "";
    },
    Failed(code) => {
        state.code = code;
        state.secret = "";
    },
}

@effect on Submit {
    match svc.session.login("ada", state.secret) {
        Ok(ok) => dispatch(Done(ok)),
        Err(e) => dispatch(Failed(e)),
    }
}

Page P {
    Stack {
        Stack {
            if $state.shown {
                TextField { label: "Secret", value: $state.secret }
            } else {
                TextField { label: "Secret", value: $state.secret, secure: true }
            }
        }
        on Submit -> dispatch(Submit)
        TextField { label: "Note", value: $state.note }
    }
}"#;

fn compile(src: &str) -> Vec<u8> {
    let file = nexus_dsl_core::parse_file(src).expect("parses");
    let (model, diags) = nexus_dsl_core::check_file(&file);
    assert!(!nexus_dsl_core::has_errors(&diags), "check: {diags:?}");
    let canonical = nexus_dsl_core::format_file(&file);
    nexus_dsl_core::lower_file(&file, &model, &canonical).expect("lowers").nxir
}

/// The login service: it sees the secret for the length of the call and keeps only whether
/// it was the canary. `answer` is what it says.
struct Login {
    answer: Result<Value, u32>,
    got_canary: bool,
    calls: Vec<String>,
}

impl EffectHost for Login {
    fn call(&mut self, service: &str, method: &str, args: &[Value]) -> Result<Value, u32> {
        self.got_canary |= matches!(args.get(1), Some(Value::Str(s)) if s == CANARY);
        self.calls.push(format!("{service}.{method}"));
        self.answer.clone()
    }
}

struct Bench<'p> {
    view: View<'p>,
    host: Login,
}

macro_rules! env {
    ($tokens:ident, $env:ident, $locale:ident) => {
        let $tokens = nexus_theme_tokens::BaseTokens;
        let (symbols, keys): (Vec<String>, Vec<u32>) = (Vec::new(), Vec::new());
        let $locale = IdentityLocale { symbols: &symbols, keys: &keys };
        let $env = FixtureEnv::default();
    };
}

impl Bench<'_> {
    /// Focuses the `nth` distinct text field of the page as it is laid out now.
    fn focus(&mut self, nth: usize) {
        let layout = nexus_layout::LayoutEngine::new()
            .layout_with_viewport(
                self.view.scene(),
                FxPx::new(320),
                Some(FxPx::new(240)),
                &nexus_text_baked::PreparedTexts::of(self.view.scene()),
            )
            .expect("lays out");
        self.view.clear_text_focus();
        let mut seen = Vec::new();
        for b in layout.boxes.iter().filter(|b| b.rect.width.0 > 0 && b.rect.height.0 > 0) {
            let (x, y) = (b.rect.x.0 + b.rect.width.0 / 2, b.rect.y.0 + b.rect.height.0 / 2);
            let hit = self.view.focus_text_at(&layout.boxes, FxPx::new(x), FxPx::new(y), &[]);
            if let Some(s) = hit {
                if !seen.contains(&s.box_id) {
                    seen.push(s.box_id);
                    if seen.len() == nth + 1 {
                        return;
                    }
                }
            }
        }
        panic!("field {nth} takes focus");
    }

    fn type_text(&mut self, text: &str) {
        env!(tokens, env, locale);
        self.view.insert_text(&tokens, &env, &locale, &mut self.host, text).expect("insert");
    }

    fn cmd(&mut self, cmd: EditCommand) -> EditResult {
        env!(tokens, env, locale);
        self.view.edit_text(&tokens, &env, &locale, &mut self.host, cmd).expect("edit")
    }

    fn undo(&mut self) -> EditResult {
        env!(tokens, env, locale);
        self.view.undo_text(&tokens, &env, &locale, &mut self.host).expect("undo")
    }

    fn redo(&mut self) -> EditResult {
        env!(tokens, env, locale);
        self.view.redo_text(&tokens, &env, &locale, &mut self.host).expect("redo")
    }

    fn submit(&mut self) {
        env!(tokens, env, locale);
        let ran = self.view.submit_text(&tokens, &env, &locale, &mut self.host).expect("submit");
        assert!(ran.is_some(), "the field's on Submit ran");
    }

    fn dispatch(&mut self, case: &str) {
        env!(tokens, env, locale);
        let (event, case) = self.view.runtime().event_case("E", case).expect("declared");
        self.view
            .dispatch(&tokens, &env, &locale, &mut self.host, event, case, Vec::new())
            .expect("dispatch");
    }

    fn field(&self, name: &str) -> Value {
        self.view.runtime().field("S", name).cloned().expect("field")
    }

    /// Everything the runtime hands out that could be written, logged or sent on: the
    /// persisted blob, every store's fields, the scene.
    fn everything(&self) -> Vec<(&'static str, Vec<u8>)> {
        let blob = self.view.runtime().persist_snapshot().unwrap_or_default();
        let stores = format!("{:?}", self.view.runtime().store_snapshot());
        let scene = format!("{:?}", self.view.scene());
        vec![("blob", blob), ("stores", stores.into_bytes()), ("scene", scene.into_bytes())]
    }
}

fn holds(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle.as_bytes())
}

fn bench(answer: Result<Value, u32>, run: impl FnOnce(&mut Bench<'_>)) {
    let nxir = compile(PAGE);
    env!(tokens, env, locale);
    let view = View::mount(&nxir, &tokens, &env, &locale).expect("mounts");
    let host = Login { answer, got_canary: false, calls: Vec::new() };
    run(&mut Bench { view, host });
}

#[test]
fn test_reject_password_in_a_blob_an_undo_step_or_the_scene() {
    for answer in [Ok(Value::Bool(true)), Err(1)] {
        bench(answer, |b| {
            b.focus(0);
            b.type_text(CANARY);
            assert_eq!(b.field("secret"), Value::Str(CANARY.into()), "the field took it");

            // While it is typed: in the store and nowhere else.
            let all = b.everything();
            let found: Vec<&str> = all
                .iter()
                .filter(|(_, bytes)| holds(bytes, CANARY))
                .map(|(name, _)| *name)
                .collect();
            assert_eq!(found, ["stores"], "typed, the secret is in its store field alone");
            let blob = &all[0].1;
            assert!(!holds(blob, "secret"), "the blob does not even name the field");
            assert_eq!(b.undo(), EditResult::None, "no undo step holds it");

            b.submit();
            assert!(b.host.got_canary, "the host got it as the call's argument");
            assert_eq!(b.host.calls, ["session.login"]);
            assert_eq!(b.field("secret"), Value::Str(String::new()), "every arm clears it");

            // After the answer: nowhere.
            for (name, bytes) in b.everything() {
                assert!(!holds(&bytes, CANARY), "the secret is still in the {name}");
            }
            assert_eq!(b.undo(), EditResult::None, "undo brings nothing back");
            assert_eq!(b.redo(), EditResult::None, "redo brings nothing back");
            assert_eq!(b.field("secret"), Value::Str(String::new()));
        });
    }
}

#[test]
fn a_field_that_shows_its_text_keeps_a_secret_binding() {
    bench(Err(5), |b| {
        b.focus(0);
        b.type_text(CANARY);
        // The eye: the same binding in a field that is not `secure` any more.
        b.dispatch("Show");
        b.focus(0);
        assert!(b.view.text_focus().is_some_and(|s| !s.secure), "the field shows its text");
        b.type_text("x");
        b.cmd(EditCommand::Backspace);
        assert_eq!(b.undo(), EditResult::None, "secret for the life of the mount: no history");
        assert_eq!(b.redo(), EditResult::None);
        assert_eq!(b.field("secret"), Value::Str(CANARY.into()));
        let blob = b.view.runtime().persist_snapshot().unwrap_or_default();
        assert!(!holds(&blob, CANARY), "and never persisted, whatever the store declares");
    });
}

#[test]
fn a_field_beside_it_is_as_before() {
    bench(Err(5), |b| {
        b.focus(1);
        b.type_text("einkauf");
        let blob = b.view.runtime().persist_snapshot().expect("a persisted field");
        assert!(holds(&blob, "einkauf"), "an ordinary @persist field is written");
        assert!(matches!(b.undo(), EditResult::Value(_)), "and has its history");
        assert_eq!(b.field("note"), Value::Str(String::new()));
        assert!(matches!(b.redo(), EditResult::Value(_)));
        assert_eq!(b.field("note"), Value::Str("einkauf".into()));
    });
}
