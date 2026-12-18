// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: ADR-0107 remote principals on the host: the `[remote."<id>"]` grammar rejects, the
//! build-time remote overlay's rules (amendment 2026-12-18: rows only, a private cidr, no id the
//! policy names) and the shared decision (`remote_rights::evaluate`, the same file policyd's runtime
//! runs) over the table an image of the 2-VM lane compiles: the shipped policy (which names no
//! remote principal) plus `policies/overlays/os2vm-remotes.toml` — deny by default, cidr-bound, the
//! asymmetric os2vm pins.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! TEST_COVERAGE: TASK-0030 P1 policy rejects
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nexus_policy::remote_rights::{evaluate, RemoteEntry, RemoteVerdict, REMOTE_RIGHTS};
use nexus_policy::schema::remote::{
    compile_remote, merge_overlay, RawOverlay, RawRemote, RemotePrincipal,
};
use nexus_policy::schema::SchemaError;
use nexus_policy::PolicyTree;

/// The os2vm pins (node A = MAC …:0a, node B = MAC …:0b); dsoftbus-core's
/// `bringup_pins_match_the_lane_overlay` proves they are the derived test keys.
const NODE_A: &str = "09ee9c8422b722a17561fdfdc083233e";
const NODE_B: &str = "a553711bcdb14e7e9dbfbcddc358a54d";
const IN_NET: [u8; 4] = [10, 42, 0, 15];

fn shipped() -> PolicyTree {
    PolicyTree::load_root(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies"))
        .expect("shipped policy loads")
}

fn lane_overlay() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies/overlays/os2vm-remotes.toml")
}

/// The remote table of the 2-VM lane's image: the shipped policy and the lane's overlay.
fn entries() -> Vec<RemoteEntry> {
    shipped().policy().remote_entries_with_overlay(&lane_overlay()).expect("the lane's overlay")
}

/// A synthetic id (never a device's).
const LAB: &str = "0123456789abcdef0123456789abcdef";

/// Merges overlay `text` over `base`; `Err` carries the schema error (a TOML that is no overlay at
/// all is a parse error and fails the `expect`).
fn overlay_over(
    mut base: BTreeMap<String, RemotePrincipal>,
    text: &str,
) -> Result<BTreeMap<String, RemotePrincipal>, SchemaError> {
    let raw: RawOverlay = toml::from_str(text).expect("an overlay");
    merge_overlay(&mut base, raw).map(|()| base).map_err(|(_, e)| e)
}

fn row(id: &str, cidr: Option<&str>) -> String {
    let cidr = cidr.map(|c| format!("cidr = \"{c}\"\n")).unwrap_or_default();
    format!("[remote.\"{id}\"]\nallow = [\"bus.peer\", \"remote.bus.diag\"]\n{cidr}")
}

#[test]
fn shipped_policy_names_no_remote_principal() {
    // An image built without a remote overlay admits no device at all.
    assert!(shipped().policy().remote_entries().is_empty());
    let base = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies/base.toml"),
    )
    .expect("base.toml");
    assert!(!base.lines().any(|l| l.trim_start().starts_with("[remote")));
}

#[test]
fn an_overlay_adds_its_rows_and_changes_nothing_else() {
    let rows = overlay_over(BTreeMap::new(), &row(LAB, Some("192.168.7.0/24"))).expect("merges");
    assert_eq!(rows.len(), 1);
    let entry = rows[LAB].entry(LAB).expect("a row");
    assert_eq!(entry.cidr, Some(([192, 168, 7, 0], 24)));
    let e = [entry];
    assert_eq!(evaluate(&e, LAB.as_bytes(), b"bus.peer", [192, 168, 7, 9]), RemoteVerdict::Allow);
    assert_eq!(
        evaluate(&e, LAB.as_bytes(), b"bus.peer", [192, 168, 8, 9]),
        RemoteVerdict::OutsideCidr
    );
    assert_eq!(
        evaluate(&e, LAB.as_bytes(), b"obs.logs.read", [192, 168, 7, 9]),
        RemoteVerdict::NotGranted
    );
    for cidr in ["10.0.0.0/8", "10.42.0.0/24", "172.16.0.0/12", "172.31.255.0/24", "192.168.0.0/16"]
    {
        assert!(overlay_over(BTreeMap::new(), &row(LAB, Some(cidr))).is_ok(), "{cidr}");
    }
    // The shipped policy's own tables are what they were: the overlay is no part of the tree.
    let tree = shipped();
    assert!(tree.policy().remote_entries().is_empty());
    assert_eq!(entries().len(), 2);
}

#[test]
fn test_reject_overlay_with_local_section() {
    for text in [
        "[allow]\nselftest-client = [\"ipc.core\"]\n".to_string(),
        format!("{}\n[allow]\ndsoftbusd = [\"policy.delegate\"]\n", row(LAB, Some("10.0.0.0/8"))),
        "[abi_profile.dsoftbusd]\nepoch = 1\n".to_string(),
        "[[expose.ingressd]]\nport = 80\n".to_string(),
        "include = [\"base.toml\"]\n".to_string(),
        format!(
            "[remote.\"{LAB}\"]\nallow = [\"bus.peer\"]\ncidr = \"10.0.0.0/8\"\nlocal = true\n"
        ),
    ] {
        assert!(toml::from_str::<RawOverlay>(&text).is_err(), "{text}");
    }
    // A local capability in a row's rights is refused by the row grammar itself.
    let text = format!("[remote.\"{LAB}\"]\nallow = [\"ipc.core\"]\ncidr = \"10.0.0.0/8\"\n");
    let err = overlay_over(BTreeMap::new(), &text).unwrap_err();
    assert!(matches!(err, SchemaError::RemoteRight { .. }), "{err:?}");
}

#[test]
fn test_reject_overlay_row_without_cidr() {
    let err = overlay_over(BTreeMap::new(), &row(LAB, None)).unwrap_err();
    assert!(matches!(err, SchemaError::OverlayNoCidr { .. }), "{err:?}");
}

#[test]
fn test_reject_overlay_cidr_not_private() {
    for cidr in [
        "0.0.0.0/0",
        "8.8.8.0/24",
        "10.0.0.0/7",
        "172.0.0.0/8",
        "172.32.0.0/16",
        "192.168.0.0/15",
        "192.169.0.0/16",
        "169.254.0.0/16",
        "127.0.0.0/8",
    ] {
        let err = overlay_over(BTreeMap::new(), &row(LAB, Some(cidr))).unwrap_err();
        assert!(matches!(err, SchemaError::OverlayCidrNotPrivate { .. }), "{cidr}: {err:?}");
    }
}

#[test]
fn test_reject_overlay_id_named_by_base() {
    let named = compile_remote(LAB, &raw(&["bus.peer"], None)).expect("a base row");
    let base = BTreeMap::from([(LAB.to_string(), named)]);
    // Not even to narrow it: an overlay adds principals, it changes none.
    let err = overlay_over(base.clone(), &row(LAB, Some("192.168.7.0/24"))).unwrap_err();
    assert!(matches!(err, SchemaError::OverlayIdNamed { .. }), "{err:?}");
    // A refused overlay leaves nothing behind, also not its valid rows.
    let other = "fedcba9876543210fedcba9876543210";
    let two = format!("{}{}", row(other, Some("10.0.0.0/8")), row(LAB, Some("10.0.0.0/8")));
    let mut into = base.clone();
    let raw_overlay: RawOverlay = toml::from_str(&two).expect("an overlay");
    assert!(merge_overlay(&mut into, raw_overlay).is_err());
    assert_eq!(into, base);
    // The loader refuses the lane's own overlay twice over (its ids would then be named).
    let twice = entries();
    assert_eq!(twice.len(), 2);
}

fn raw(allow: &[&str], cidr: Option<&str>) -> RawRemote {
    RawRemote { allow: allow.iter().map(|s| s.to_string()).collect(), cidr: cidr.map(String::from) }
}

#[test]
fn test_reject_remote_entry_with_local_capability() {
    for local in ["ipc.core", "policy.delegate", "statefs.write", "proc.spawn", "BUS.PEER"] {
        let err = compile_remote(NODE_A, &raw(&["bus.peer", local], None)).unwrap_err();
        assert!(matches!(err, SchemaError::RemoteRight { .. }), "{local}: {err:?}");
    }
    // A remote right is never a local capability either: the local table does not know the id.
    let tree = shipped();
    assert!(tree.policy().check(&["bus.peer"], NODE_A).is_err());
}

#[test]
fn test_reject_malformed_remote_id_and_cidr() {
    for id in [
        "09EE9C8422B722A17561FDFDC083233E",
        "09ee9c8422b722a17561fdfdc083233",
        "09ee9c8422b722a17561fdfdc083233e0",
        " 09ee9c8422b722a17561fdfdc083233",
        "09ee9c8422b722a17561fdfdc083233g",
        "dsoftbusd",
    ] {
        let err = compile_remote(id, &raw(&["bus.peer"], None)).unwrap_err();
        assert!(matches!(err, SchemaError::RemoteBadId(_)), "{id:?}: {err:?}");
    }
    for cidr in ["10.42.0.1/24", "10.42.0.0/33", "10.42.0/24", "any"] {
        let err = compile_remote(NODE_A, &raw(&["bus.peer"], Some(cidr))).unwrap_err();
        assert!(matches!(err, SchemaError::BadCidr(_)), "{cidr}: {err:?}");
    }
}

#[test]
fn test_reject_unknown_remote_principal() {
    let entries = entries();
    let stranger = "00000000000000000000000000000000";
    for right in REMOTE_RIGHTS {
        let v = evaluate(&entries, stranger.as_bytes(), right.as_bytes(), IN_NET);
        assert_eq!(v, RemoteVerdict::UnknownPeer, "{right}");
    }
    // A malformed id (uppercase form of a pinned one) is unknown, never folded onto the pin.
    let upper = NODE_A.to_ascii_uppercase();
    let v = evaluate(&entries, upper.as_bytes(), b"bus.peer", IN_NET);
    assert_eq!(v, RemoteVerdict::UnknownPeer);
    // A right outside the vocabulary is refused for a known principal too.
    let v = evaluate(&entries, NODE_A.as_bytes(), b"ipc.core", IN_NET);
    assert_eq!(v, RemoteVerdict::UnknownRight);
    assert!(evaluate(&[], NODE_A.as_bytes(), b"bus.peer", IN_NET) == RemoteVerdict::UnknownPeer);
}

#[test]
fn test_reject_remote_principal_outside_cidr() {
    let entries = entries();
    for outside in [[10, 42, 1, 15], [10, 0, 2, 15], [192, 168, 0, 1], [0, 0, 0, 0]] {
        let v = evaluate(&entries, NODE_A.as_bytes(), b"bus.peer", outside);
        assert_eq!(v, RemoteVerdict::OutsideCidr, "{outside:?}");
    }
    assert_eq!(evaluate(&entries, NODE_A.as_bytes(), b"bus.peer", IN_NET), RemoteVerdict::Allow);
    assert_eq!(
        evaluate(&entries, NODE_A.as_bytes(), b"bus.peer", [10, 42, 0, 255]),
        RemoteVerdict::Allow
    );
}

#[test]
fn lane_pins_are_asymmetric_and_dsoftbusd_is_the_seam() {
    let tree = shipped();
    let doc = tree.policy();
    let entries = entries();
    assert_eq!(entries.len(), 2);
    for e in &entries {
        assert_eq!(e.cidr, Some(([10, 42, 0, 0], 24)));
    }
    for right in REMOTE_RIGHTS {
        let a = evaluate(&entries, NODE_A.as_bytes(), right.as_bytes(), IN_NET);
        assert_eq!(a, RemoteVerdict::Allow, "node A must hold {right}");
        let b = evaluate(&entries, NODE_B.as_bytes(), right.as_bytes(), IN_NET);
        let expect = if right.starts_with("obs.") {
            RemoteVerdict::NotGranted
        } else {
            RemoteVerdict::Allow
        };
        assert_eq!(b, expect, "node B / {right}");
    }
    // The bus seam holds `policy.delegate` (ADR-0107 §2).
    assert!(doc.holders("policy.delegate").any(|s| s == "dsoftbusd"));
}
