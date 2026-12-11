// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: ADR-0107 remote principals on the host: the `[remote."<id>"]` grammar rejects, and the
//! shared decision (`remote_rights::evaluate`, the same file policyd's runtime runs) over the shipped
//! `policies/base.toml`: deny by default, cidr-bound, the asymmetric os2vm pins.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! TEST_COVERAGE: TASK-0030 P1 policy rejects
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use std::path::Path;

use nexus_policy::remote_rights::{evaluate, RemoteEntry, RemoteVerdict, REMOTE_RIGHTS};
use nexus_policy::schema::remote::{compile_remote, RawRemote};
use nexus_policy::schema::SchemaError;
use nexus_policy::PolicyTree;

/// The os2vm pins (node A = MAC …:0a, node B = MAC …:0b); dsoftbus-core's
/// `bringup_pins_match_the_shipped_policy` proves they are the derived test keys.
const NODE_A: &str = "09ee9c8422b722a17561fdfdc083233e";
const NODE_B: &str = "a553711bcdb14e7e9dbfbcddc358a54d";
const IN_NET: [u8; 4] = [10, 42, 0, 15];

fn shipped() -> PolicyTree {
    PolicyTree::load_root(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies"))
        .expect("shipped policy loads")
}

fn entries() -> Vec<RemoteEntry> {
    shipped().policy().remote_entries()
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
fn shipped_pins_are_asymmetric_and_dsoftbusd_is_the_seam() {
    let tree = shipped();
    let doc = tree.policy();
    let entries = doc.remote_entries();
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
