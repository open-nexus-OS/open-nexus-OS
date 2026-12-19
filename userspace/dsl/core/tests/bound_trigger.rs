// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! NX0417 at the checker: a handler for the very trigger a widget binds its value on sits beside
//! the bind on the field's own node, and a press takes one of the two — the launcher's search
//! (2026-12-19) dispatched `QueryChanged` and never focused. The dispatch belongs on the
//! wrapper, where it fires after the bind wrote the value.

use nexus_dsl_core::{check_file, parse_file, DiagCode};

fn codes(view: &str) -> Vec<DiagCode> {
    let src = format!("Event E {{ Go, }}\nStore S {{ q: Str = \"\", lit: Bool = false, }}\nreduce E {{ Go => state.lit = true, }}\nPage P {{\n{view}\n}}\n");
    let file = parse_file(&src).expect("parses");
    check_file(&file).1.iter().map(|d| d.code).collect()
}

#[test]
fn test_reject_a_change_handler_beside_a_bound_field() {
    for field in [
        "SearchBar { value: $state.q, placeholder: \"Find\" }",
        "TextField { value: $state.q, label: \"Name\" }",
    ] {
        let inline =
            format!("    Stack {{\n        {field}\n        on Change -> dispatch(Go)\n    }}");
        assert!(codes(&inline).contains(&DiagCode::BoundTrigger), "{field}: {:?}", codes(&inline));
    }
}

#[test]
fn the_wrapper_or_an_unbound_field_takes_the_handler() {
    let wrapped =
        "    Stack {\n        SearchBar { value: $state.q, placeholder: \"Find\" }\n    }\n    on Change -> dispatch(Go)";
    assert!(codes(wrapped).is_empty(), "{:?}", codes(wrapped));
    // A field showing text it does not bind (no `$state` path) has no bind to compete with.
    let unbound = "    Stack {\n        TextField { value: \"x\", label: \"Name\" }\n        on Change -> dispatch(Go)\n    }";
    assert!(!codes(unbound).contains(&DiagCode::BoundTrigger), "{:?}", codes(unbound));
    // A tap handler on a bound toggle replaces its bind on purpose (the event flips the field
    // and runs its effect): no NX0417.
    let toggle = "    Toggle { checked: $state.lit, label: \"On\" }\n    on Tap -> dispatch(Go)";
    assert!(!codes(toggle).contains(&DiagCode::BoundTrigger), "{:?}", codes(toggle));
}
