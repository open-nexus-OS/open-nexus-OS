// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TASK-0023B Cut P4-05 — CLI subcommand integration tests for
//! `nexus-proof-manifest`. Invokes the compiled binary via
//! `env!("CARGO_BIN_EXE_nexus-proof-manifest")` against the on-disk
//! `source/apps/selftest-client/proof-manifest.toml` so that drift between
//! the parser library and the CLI surface is caught at `cargo test` time
//! (before `scripts/qemu-test.sh` consumes it).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (test-only)
//! TEST_COVERAGE: cargo test -p nexus-proof-manifest --test cli_smoke
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_nexus-proof-manifest");

fn manifest_path() -> PathBuf {
    // Tests run with CWD = crate root (source/libs/nexus-proof-manifest);
    // walk up to repo root and resolve the canonical manifest location.
    // P5-00: the on-disk manifest is now a v2 split tree; the root file
    // is `proof-manifest/manifest.toml` (the legacy single-file
    // `proof-manifest.toml` was deleted in P5-00).
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    crate_dir
        .ancestors()
        .nth(3) // .../source/libs/nexus-proof-manifest -> repo root
        .expect("repo root")
        .join("source/apps/selftest-client/proof-manifest/manifest.toml")
}

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(BIN).args(args).output().expect("invoke nexus-proof-manifest CLI");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn manifest_arg() -> String {
    format!("--manifest={}", manifest_path().display())
}

#[test]
fn verify_subcommand_accepts_on_disk_manifest() {
    let (code, stdout, stderr) = run(&["verify", &manifest_arg()]);
    assert_eq!(code, 0, "verify failed: stdout=`{stdout}` stderr=`{stderr}`");
}

#[test]
fn list_phases_full_returns_twelve_phase_ladder() {
    let (code, stdout, stderr) = run(&["list-phases", "--profile=full", &manifest_arg()]);
    assert_eq!(code, 0, "stderr=`{stderr}`");
    let phases: Vec<&str> = stdout.lines().filter(|l| !l.is_empty()).collect();
    // RFC-0014 v2 declares a 12-phase ladder; the manifest is normative.
    assert_eq!(phases.len(), 12, "phases={phases:?}");
    assert_eq!(phases.first(), Some(&"bringup"));
    assert_eq!(phases.last(), Some(&"end"));
}

#[test]
fn runner_follows_the_declared_profile() {
    // TASK-0331 P0 (runner truth): `just test-os <profile>` runs what this prints.
    let (code, stdout, stderr) = run(&["runner", "--profile=os2vm", &manifest_arg()]);
    assert_eq!(code, 0, "stderr=`{stderr}`");
    assert_eq!(stdout.trim(), "tools/os2vm.sh");
    let (code, stdout, stderr) = run(&["runner", "--profile=dhcp", &manifest_arg()]);
    assert_eq!(code, 0, "stderr=`{stderr}`");
    assert_eq!(stdout.trim(), "scripts/qemu-test.sh");
    // `quic-required` was folded into os2vm: it is no profile any more.
    let (code, _stdout, _stderr) = run(&["runner", "--profile=quic-required", &manifest_arg()]);
    assert_ne!(code, 0);
}

#[test]
fn list_env_os2vm_is_lossy_and_carries_no_remote_flags() {
    // TASK-0331 P0 S9: the runner (tools/os2vm.sh) owns the 2-VM ladder; the profile only sets
    // the relay's loss (every 13th bus-session frame per direction) — the REQUIRE_DSOFTBUS* trio
    // of the single-VM ladder is gone.
    let (code, stdout, stderr) = run(&["list-env", "--profile=os2vm", &manifest_arg()]);
    assert_eq!(code, 0, "stderr=`{stderr}`");
    assert!(
        stdout.lines().any(|l| l == "OS2VM_DROP_SESSION_EVERY=13"),
        "missing `OS2VM_DROP_SESSION_EVERY=13` in stdout=`{stdout}`"
    );
    assert!(!stdout.contains("REQUIRE_DSOFTBUS"), "stdout=`{stdout}`");
}

#[test]
fn list_env_json_format_emits_object() {
    let (code, stdout, stderr) =
        run(&["list-env", "--profile=os2vm", "--format=json", &manifest_arg()]);
    assert_eq!(code, 0, "stderr=`{stderr}`");
    let trimmed = stdout.trim();
    assert!(trimmed.starts_with('{') && trimmed.ends_with('}'), "stdout=`{trimmed}`");
    assert!(trimmed.contains("\"OS2VM_DROP_SESSION_EVERY\":\"13\""), "stdout=`{trimmed}`");
}

#[test]
fn list_markers_full_is_byte_identical_lower_bound() {
    // Profile `full` lists every declared marker whose `emit_when` matches and
    // whose `forbidden_when` does not. Baseline history: ~476 after the
    // TASK-0055/0056 ladders; ~542 after the 2026-07 repo-hygiene back-fill
    // (all remaining SELFTEST FAIL/diagnostic literals declared per Rule 3,
    // visible-bootstrap-only markers removed with that profile); ~627 after
    // the TASK-0049/0049B reliability spine (reanimated exec/crash/minidump
    // chain, exit-reason truth, supervision sweep + fault-injector markers);
    // ~703 after the OTA lane (TASK-0315 block plane, TASK-0198/0036 gates,
    // TASK-0289-A nxboot boot-flip rungs); ~784 after TASK-0324 P5 (the
    // fence-rights kernel proof `KSELFTEST: fence transfer ok` and the four
    // boot-stage markers `stage: platform|display-ready|session-start|
    // shell-visible`, which are printed at the signal site and were never
    // declared before); ~875 after TASK-0327B P4 H0 (the board's vocabulary in
    // `markers/board.toml`, the selftest-client's `skipped (no device granted)`
    // probes, init's control-frame witnesses); ~968 after the GPU desktop's
    // board rungs (TASK-0215 P2c–P6), TASK-0333 6a (a death is an event: the
    // kernel's exit and EOF rungs, the reaper, the memory loops) and TASK-0334
    // (the UX contract's judged lines); ~1070 after TASK-0346–0348 (the keys
    // and the caret, the security rungs, the surfaces by reference, the
    // windows that grow and the compositor's restart); ~1167 after the SMP
    // lane up to TASK-0364 (time rights and their loans, the frame path's
    // budgets, pictures, threads of a process and the wait on a word). If it
    // drifts outside the range, the harness must be told.
    let (code, stdout, stderr) = run(&["list-markers", "--profile=full", &manifest_arg()]);
    assert_eq!(code, 0, "stderr=`{stderr}`");
    let count = stdout.lines().filter(|l| !l.is_empty()).count();
    assert!(
        (1100..=1260).contains(&count),
        "list-markers full produced {count} markers; expected ~1167 (range 1100..=1260)"
    );
}

#[test]
fn list_forbidden_os2vm_returns_three_markers() {
    let (code, stdout, stderr) = run(&["list-forbidden", "--profile=os2vm", &manifest_arg()]);
    assert_eq!(code, 0, "stderr=`{stderr}`");
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.is_empty()).collect();
    // The on-disk manifest forbids exactly three markers on the 2-VM lane (quic-required folded
    // in): tcp transport selection, quic-disabled fallback, fallback-ok signal. (`quic msg1
    // timeout` went with the single-VM probe, TASK-0331 P0 S9.)
    assert_eq!(lines.len(), 3, "expected 3 forbidden markers for os2vm, got {lines:?}");
    assert!(lines.iter().any(|l| l.contains("quic")), "{lines:?}");
}

#[test]
fn unknown_subcommand_exits_nonzero() {
    let (code, _stdout, stderr) = run(&["does-not-exist", &manifest_arg()]);
    assert_ne!(code, 0, "expected non-zero exit; stderr=`{stderr}`");
}

#[test]
fn unknown_profile_exits_nonzero() {
    let (code, _stdout, stderr) = run(&["list-env", "--profile=__nope__", &manifest_arg()]);
    assert_ne!(code, 0, "expected non-zero exit; stderr=`{stderr}`");
}

#[test]
fn missing_manifest_exits_nonzero() {
    let (code, _stdout, stderr) =
        run(&["verify", "--manifest=/does/not/exist/proof-manifest.toml"]);
    assert_ne!(code, 0, "expected non-zero exit; stderr=`{stderr}`");
}
