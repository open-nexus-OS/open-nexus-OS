// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Process-boundary tests for `nx net perf` (a whole reading beside the stock system's, one
//!          that is not whole) and for `nx net status`: the last state per interface and the
//!          states it went through, the switch held and off, a line the console cut, a log
//!          without the stack, the JSON record, and that nothing identifying can be printed.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 8 integration tests over fixtures/net/*.txt (synthetic lines).
//!
//! TEST_SCOPE:
//!   - the_last_state_and_the_way_there
//!   - a_switched_off_interface_says_off_not_held
//!   - test_reject_a_cut_state_line_under_check
//!   - test_reject_an_expected_state_the_log_does_not_end_in
//!   - a_log_without_the_stack_says_so
//!   - json_carries_the_record
//!   - a_speed_reading_stands_beside_the_stock_system_s
//!   - test_reject_a_log_without_a_whole_speed_reading
//!
//! ADR: docs/adr/0111-an-app-hears-the-network-through-its-own-stack-session.md

use std::path::PathBuf;
use std::process::{Command, Output};

fn nx(fixture: &str, extra: &[&str]) -> Output {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/net").join(fixture);
    Command::new(env!("CARGO_BIN_EXE_nx"))
        .args(["net", "status"])
        .arg(path)
        .args(extra)
        .output()
        .expect("nx runs")
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn the_last_state_and_the_way_there() {
    let o = nx("lease.txt", &["--check", "--expect", "bound"]);
    let out = text(&o);
    assert!(o.status.success(), "{out}");
    for needle in [
        "interface 0 (ethernet)",
        "switch   on",
        "link     up, 1000 Mbit/s",
        "state    bound",
        "address  dhcp, /24, gateway yes, name servers 2, time servers 1",
        "lease    86399 s left when said",
        // A console prefix before the service's line does not hide it.
        "said     4 line(s): absent > down > acquiring > bound",
        "check ok",
    ] {
        assert!(out.contains(needle), "missing {needle:?} in:\n{out}");
    }
}

#[test]
fn a_switched_off_interface_says_off_not_held() {
    let o = nx("switched_off.txt", &["--check", "--expect", "down"]);
    let out = text(&o);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("switch   off"), "{out}");
    assert!(!out.contains("held"), "the last line decides: {out}");
    assert!(out.contains("address  none") && !out.contains("lease"), "{out}");
    assert!(out.contains("said     2 line(s): down"), "a repeated state is one step: {out}");
}

#[test]
fn test_reject_a_cut_state_line_under_check() {
    let lenient = nx("cut.txt", &[]);
    let out = text(&lenient);
    assert!(lenient.status.success(), "without --check a cut line is reported: {out}");
    assert!(out.contains("state    bound") && out.contains("malformed: net: state"), "{out}");

    let strict = nx("cut.txt", &["--check"]);
    let out = text(&strict);
    assert!(!strict.status.success(), "{out}");
    assert!(out.contains("check FAILED") && out.contains("1 state line(s) do not parse"), "{out}");
}

#[test]
fn test_reject_an_expected_state_the_log_does_not_end_in() {
    let o = nx("switched_off.txt", &["--check", "--expect", "bound"]);
    let out = text(&o);
    assert!(!o.status.success(), "{out}");
    assert!(out.contains("no interface's last state is `bound`"), "{out}");
}

#[test]
fn a_log_without_the_stack_says_so() {
    let o = nx("no_stack.txt", &[]);
    let out = text(&o);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("no `net: state` line"), "{out}");
    let strict = nx("no_stack.txt", &["--check", "--expect", "bound"]);
    assert!(!strict.status.success(), "an expected state needs an interface");
}

#[test]
fn json_carries_the_record() {
    let o = nx("lease.txt", &["--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("json");
    let iface = &v["data"]["interfaces"][0];
    assert_eq!(iface["state"], "bound");
    assert_eq!(iface["medium"], "eth");
    assert_eq!(iface["admin"], "on");
    assert_eq!(iface["mbit"], 1000);
    assert_eq!(iface["lease_s"], 86399);
    assert_eq!(iface["lines"], 4);
    assert_eq!(v["data"]["malformed"], 0);
    // The record has no field an address, a name or a hardware address could sit in.
    let keys: Vec<&str> = iface.as_object().expect("object").keys().map(String::as_str).collect();
    for key in &keys {
        assert!(
            [
                "ifindex", "medium", "admin", "link_up", "mbit", "state", "addr", "prefix",
                "gateway", "dns", "ntp", "lease_s", "lines", "path"
            ]
            .contains(key),
            "unexpected field {key}"
        );
    }
}

fn perf(log: &std::path::Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nx"))
        .args(["net", "perf"])
        .arg(log)
        .args(extra)
        .output()
        .expect("nx runs")
}

#[test]
fn a_speed_reading_stands_beside_the_stock_system_s() {
    let log = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/net/perf.txt");
    let o = perf(&log, &["--check"]);
    let out = text(&o);
    assert!(o.status.success(), "{out}");
    // The repo's own reference is found from the test's working directory.
    for needle in ["net: perf (if=eth down=640.0 up=500.0", "% of the stock system's", "check ok"] {
        assert!(out.contains(needle), "missing {needle:?} in:\n{out}");
    }
}

#[test]
fn test_reject_a_log_without_a_whole_speed_reading() {
    let dir = tempfile::tempdir().expect("dir");
    let log = dir.path().join("uart.log");
    std::fs::write(&log, "net: smoltcp iface up\n").expect("log");
    let o = perf(&log, &["--check"]);
    assert!(
        !o.status.success() && text(&o).contains("no `SELFTEST: net perf` line"),
        "{}",
        text(&o)
    );
    assert!(perf(&log, &[]).status.success(), "without --check it only says so");
    std::fs::write(&log, "SELFTEST: net perf FAIL (dir=up)\n").expect("log");
    let o = perf(&log, &["--check"]);
    assert!(!o.status.success() && text(&o).contains("perf FAIL (dir=up)"), "{}", text(&o));
}
