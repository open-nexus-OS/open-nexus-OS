// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A service method may carry a name the language keeps for itself: `svc.vault.state(user)` is a
//! call, although `state` opens a reducer's state read everywhere else.

use nexus_dsl_core::parse_file;

fn page(effect: &str) -> String {
    format!(
        "Event E {{ Go, Done(Int), }}\nStore S {{ n: Int = 0, }}\nreduce E {{ Go => state.n = 1, Done(v) => state.n = v, }}\n@effect on Go {{\n{effect}\n}}\nPage P {{\n    Text(\"x\")\n}}\n"
    )
}

fn call(call: &str) -> String {
    page(&format!(
        "    match {call} {{\n        Ok(v) => dispatch(Done(1)),\n        Err(e) => dispatch(Done(0)),\n    }}"
    ))
}

#[test]
fn a_service_method_may_be_named_state() {
    parse_file(&call("svc.vault.state(\"ada\")")).unwrap_or_else(|why| panic!("{why:?}"));
}

#[test]
fn test_reject_state_as_a_service_or_in_the_middle_of_a_path() {
    // The same page with a plain name parses: what fails below is the path.
    parse_file(&call("svc.vault.list()")).unwrap_or_else(|why| panic!("{why:?}"));
    for path in ["svc.state.get()", "svc.vault.state.more()", "svc.vault.state"] {
        assert!(parse_file(&call(path)).is_err(), "{path} parsed");
    }
}
