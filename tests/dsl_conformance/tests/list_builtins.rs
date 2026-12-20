// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the `(state, event) → state'` corpus for the selection and search builtins
//! (RFC-0133, `ir.md` list operations): `contains`/`without` keep a multi-selection,
//! `mru` keeps the recent searches, `matches` filters a list of sections — each lowered by the
//! compiler and evaluated by the runtime in a reducer, the way the apps use them.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use dsl_conformance::{compile, Harness};
use nexus_dsl_runtime::{NoIo, Value};

fn s(text: &str) -> Value {
    Value::Str(text.into())
}

const SELECTION: &str = r#"
Store S { sel: List<Str> = [], many: Int = 0, }
Event E { Toggle(Str), Clear, }
reduce E {
    Toggle(path) => {
        if contains(state.sel, path) {
            state.sel = without(state.sel, path);
        } else {
            state.sel = state.sel + [path];
        }
        if len(state.sel) > 1 {
            state.many = 1;
        } else {
            state.many = 0;
        }
    },
    Clear => state.sel = [],
}
"#;

#[test]
fn contains_and_without_toggle_a_multi_selection() {
    let nxir = compile(SELECTION);
    let mut h = Harness::mount(&nxir);
    h.dispatch(&mut NoIo, "E", "Toggle", vec![s("/Bilder/a.jpg")]);
    h.dispatch(&mut NoIo, "E", "Toggle", vec![s("/Bilder/b.jpg")]);
    h.assert_field("S", "sel", &Value::List(vec![s("/Bilder/a.jpg"), s("/Bilder/b.jpg")]));
    h.assert_field("S", "many", &Value::Int(1));
    h.dispatch(&mut NoIo, "E", "Toggle", vec![s("/Bilder/a.jpg")]);
    h.assert_field("S", "sel", &Value::List(vec![s("/Bilder/b.jpg")]));
    h.assert_field("S", "many", &Value::Int(0));
}

#[test]
fn mru_keeps_five_recent_searches_newest_first() {
    let nxir = compile(
        r#"
Store S { recent: List<Str> = [], }
Event E { Remember(Str), }
reduce E { Remember(q) => state.recent = take(mru(state.recent, q), 5), }
"#,
    );
    let mut h = Harness::mount(&nxir);
    for q in ["Akku", "WLAN", "  ", "akku", "Ton", "Netz", "Bild", "Uhr"] {
        h.dispatch(&mut NoIo, "E", "Remember", vec![s(q)]);
    }
    let want = ["Uhr", "Bild", "Netz", "Ton", "akku"];
    h.assert_field("S", "recent", &Value::List(want.iter().map(|q| s(q)).collect()));
}

#[test]
fn matches_filters_sections_by_title_and_description() {
    let nxir = compile(
        r#"
Store S { hits: List<Str> = [], }
Event E { Filter(Str), }
reduce E {
    Filter(q) => {
        state.hits = [];
        if matches("Verbindungen WLAN, Ethernet", q) {
            state.hits = state.hits + ["connections"];
        }
        if matches("Sound & Töne Lautstärke", q) {
            state.hits = state.hits + ["sound"];
        }
    },
}
"#,
    );
    let mut h = Harness::mount(&nxir);
    h.dispatch(&mut NoIo, "E", "Filter", vec![s("wlan")]);
    h.assert_field("S", "hits", &Value::List(vec![s("connections")]));
    h.dispatch(&mut NoIo, "E", "Filter", vec![s("")]);
    h.assert_field("S", "hits", &Value::List(vec![s("connections"), s("sound")]));
    h.dispatch(&mut NoIo, "E", "Filter", vec![s("drucker")]);
    h.assert_field("S", "hits", &Value::List(vec![]));
}
