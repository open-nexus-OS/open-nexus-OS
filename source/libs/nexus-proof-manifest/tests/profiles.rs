// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TASK-0023B Cut P4-05 — accept + reject suite for harness
//! profile resolution. Pins the inheritance chain semantics
//! (`extends` flattening, child shadowing, cycle rejection) and locks the
//! on-disk manifest's `[profile.full|smp|dhcp|os2vm|quic-required]`
//! catalog so that `qemu-test.sh` / `tools/os2vm.sh` can rely on it.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (test-only)
//! TEST_COVERAGE: cargo test -p nexus-proof-manifest --test profiles
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use nexus_proof_manifest::{parse, ParseError};

const PROLOGUE: &str = r#"[meta]
schema_version = "1"
default_profile = "full"

[phase.bringup]
order = 1
"#;

#[test]
fn accept_on_disk_catalog() {
    // P5-00: on-disk manifest is a v2 split tree under `proof-manifest/`.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/selftest-client/proof-manifest/manifest.toml"
    );
    let m = nexus_proof_manifest::parse_path(std::path::Path::new(path))
        .unwrap_or_else(|e| panic!("on-disk manifest must parse: {e}"));

    for required in ["full", "smp", "smp1", "dhcp", "os2vm"] {
        assert!(m.profiles.contains_key(required), "manifest must declare profile `{required}`");
    }
    // TASK-0331 P0: `quic-required` is folded into `os2vm` (one bus transport, a QUIC lane
    // without a peer proves nothing) — it must not come back.
    assert!(!m.profiles.contains_key("quic-required"), "quic-required was folded into os2vm");

    // `os2vm` is lossy by default (TASK-0331 P0 S9): the relay drops every 13th bus-session
    // frame per direction; the runner owns the ladder, so no REQUIRE_DSOFTBUS* flag remains.
    let os2vm_env = m.resolve_env_chain("os2vm").expect("os2vm env resolution");
    assert_eq!(
        os2vm_env.get("OS2VM_DROP_SESSION_EVERY").map(String::as_str),
        Some("13"),
        "os2vm env must carry OS2VM_DROP_SESSION_EVERY=13"
    );
    assert!(
        !os2vm_env.keys().any(|k| k.starts_with("REQUIRE_DSOFTBUS")),
        "os2vm env must not carry a REQUIRE_DSOFTBUS* flag"
    );

    // The 2-VM lane forbids the TCP-fallback markers (`forbidden_when = os2vm`, quic-required
    // folded in); a forbidden marker never appears in the same profile's expected list.
    let quic_expected: Vec<&str> =
        m.expected_markers("os2vm").map(|m| m.literal.as_str()).collect();
    let quic_forbidden: Vec<&str> =
        m.forbidden_markers("os2vm").map(|m| m.literal.as_str()).collect();
    assert!(!quic_forbidden.is_empty(), "os2vm must declare forbidden markers");
    for forb in &quic_forbidden {
        assert!(
            !quic_expected.contains(forb),
            "marker `{forb}` is forbidden under os2vm, must not appear in expected list"
        );
    }
}

/// Lane topology is DECLARED, and the two boot lanes must not blur into each
/// other: `smp1` is the deterministic 1-hart gate (`-smp 1` + icount, no
/// secondary-hart demands), `smp` is the 2-hart MTTCG lane. This pins the
/// exact env the harness resolves for both, so a lane cannot silently become
/// the other one again (2026-07-25: `ci-os-smp1` passed `SMP=1` to
/// `[profile.smp]`, whose `SMP=2 QEMU_NO_ICOUNT=1` won — the "deterministic"
/// gate was the MTTCG lane and inherited its flaky
/// `KSELFTEST: runtime timer budget ok`).
#[test]
fn accept_boot_lane_topology_is_declared() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/selftest-client/proof-manifest/manifest.toml"
    );
    let m = nexus_proof_manifest::parse_path(std::path::Path::new(path))
        .unwrap_or_else(|e| panic!("on-disk manifest must parse: {e}"));

    let smp1 = m.resolve_env_chain("smp1").expect("smp1 env resolution");
    assert_eq!(smp1.get("SMP").map(String::as_str), Some("1"), "smp1 lane must declare 1 hart");
    assert_eq!(
        smp1.get("QEMU_NO_ICOUNT").map(String::as_str),
        Some("0"),
        "smp1 lane must keep icount ON — it is the reproducible gate"
    );
    assert!(
        !smp1.contains_key("REQUIRE_SMP"),
        "smp1 runs on one hart: it must not demand secondary-hart proofs"
    );
    assert_eq!(
        smp1.get("QEMU_DISPLAY_BACKEND").map(String::as_str),
        Some("none"),
        "smp1 extends headless, so the display backend stays off"
    );

    let smp = m.resolve_env_chain("smp").expect("smp env resolution");
    assert_eq!(smp.get("SMP").map(String::as_str), Some("2"), "smp lane must declare 2 harts");
    assert_eq!(smp.get("REQUIRE_SMP").map(String::as_str), Some("1"));
    assert_eq!(
        smp.get("QEMU_NO_ICOUNT").map(String::as_str),
        Some("1"),
        "real parallelism is impossible under icount"
    );
}

/// Cross-lane invariant: demanding the secondary-hart result-proofs
/// (`REQUIRE_SMP=1` → `KINIT: cpu1 online`, `smp exec cpu1`, `smp per-hart
/// ticks`, `runtime timer budget`) is only satisfiable with at least two
/// harts. A profile that asks for them on one hart is a contradiction the
/// harness can only discover by booting and failing, so it fails here instead.
#[test]
fn reject_require_smp_without_two_harts_on_disk() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/selftest-client/proof-manifest/manifest.toml"
    );
    let m = nexus_proof_manifest::parse_path(std::path::Path::new(path))
        .unwrap_or_else(|e| panic!("on-disk manifest must parse: {e}"));

    for name in m.profiles.keys() {
        let env = m.resolve_env_chain(name).expect("env resolution");
        if env.get("REQUIRE_SMP").map(String::as_str) != Some("1") {
            continue;
        }
        let harts: u32 = env
            .get("SMP")
            .unwrap_or_else(|| panic!("profile `{name}` sets REQUIRE_SMP=1 but declares no SMP"))
            .parse()
            .unwrap_or_else(|e| panic!("profile `{name}` has a non-numeric SMP: {e}"));
        assert!(
            harts >= 2,
            "profile `{name}` demands secondary-hart proofs (REQUIRE_SMP=1) with SMP={harts}"
        );
    }
}

#[test]
fn accept_extends_chain_flattens_with_child_shadow() {
    let src = format!(
        "{PROLOGUE}\n\
        [profile.parent]\n\
        runner = \"scripts/run.sh\"\n\
        env = {{ A = \"parent\", B = \"parent\" }}\n\
        \n\
        [profile.child]\n\
        extends = \"parent\"\n\
        env = {{ B = \"child\", C = \"child\" }}\n"
    );
    let m = parse(&src).expect("parse");
    let env = m.resolve_env_chain("child").expect("resolve");
    assert_eq!(env.get("A").map(String::as_str), Some("parent"));
    assert_eq!(env.get("B").map(String::as_str), Some("child"));
    assert_eq!(env.get("C").map(String::as_str), Some("child"));
}

#[test]
fn reject_extends_unknown_parent() {
    let src = format!(
        "{PROLOGUE}\n\
        [profile.full]\n\
        \n\
        [profile.child]\n\
        extends = \"missing\"\n"
    );
    let err = parse(&src).expect_err("must reject");
    assert!(
        matches!(err, ParseError::ProfileUnknownParent { .. }),
        "expected ProfileUnknownParent, got {err:?}"
    );
}

#[test]
fn reject_extends_cycle_two_node() {
    let src = format!(
        "{PROLOGUE}\n\
        [profile.full]\n\
        \n\
        [profile.a]\n\
        extends = \"b\"\n\
        \n\
        [profile.b]\n\
        extends = \"a\"\n"
    );
    let err = parse(&src).expect_err("must reject");
    assert!(
        matches!(err, ParseError::ProfileExtendsCycle(_)),
        "expected ProfileExtendsCycle, got {err:?}"
    );
}

#[test]
fn reject_runtime_only_profile_with_runner() {
    let src = format!(
        "{PROLOGUE}\n\
        [profile.full]\n\
        \n\
        [profile.bringup]\n\
        runtime_only = true\n\
        runner = \"scripts/run.sh\"\n"
    );
    let err = parse(&src).expect_err("must reject");
    assert!(
        matches!(err, ParseError::ProfileRuntimeOnlyWithRunner(ref p) if p == "bringup"),
        "expected ProfileRuntimeOnlyWithRunner, got {err:?}"
    );
}

#[test]
fn reject_unknown_profile_body_key() {
    let src = format!(
        "{PROLOGUE}\n\
        [profile.full]\n\
        oops = \"typo\"\n"
    );
    let err = parse(&src).expect_err("must reject");
    assert!(
        matches!(err, ParseError::ProfileBodyInvalid { ref profile, .. } if profile == "full"),
        "expected ProfileBodyInvalid, got {err:?}"
    );
}
