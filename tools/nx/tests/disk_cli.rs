// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Process-boundary tests for `nx disk perf` (TASK-0318 P1): a whole reading names the
//! bound and is green, a log without one is not.
//! OWNERS: @tools-team

use std::process::{Command, Output};

fn perf(log: &std::path::Path, more: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nx"))
        .args(["disk", "perf"])
        .arg(log)
        .args(more)
        .output()
        .expect("nx runs")
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn a_whole_reading_names_the_bound() {
    let dir = tempfile::tempdir().expect("dir");
    let log = dir.path().join("uart.log");
    std::fs::write(&log, include_str!("fixtures/disk/perf.txt")).expect("log");
    let o = perf(&log, &["--check"]);
    let out = text(&o);
    assert!(o.status.success(), "{out}");
    for needle in ["disk: perf (", "file read=20.9 write=10.4 MB/s", "the bound is", "check ok"] {
        assert!(out.contains(needle), "{needle}: {out}");
    }
}

#[test]
fn test_reject_a_log_without_a_disk() {
    let dir = tempfile::tempdir().expect("dir");
    let log = dir.path().join("uart.log");
    std::fs::write(&log, "blkd: ready\n").expect("log");
    let o = perf(&log, &["--check"]);
    assert!(!o.status.success() && text(&o).contains("no `blkd: perf` line"), "{}", text(&o));
    assert!(perf(&log, &[]).status.success(), "without --check it only says so");
}
