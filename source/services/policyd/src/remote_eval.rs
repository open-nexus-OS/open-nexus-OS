// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: ADR-0107 `OP_REMOTE_EVAL`. The bus seam asks whether a remote principal (a device id) holds
//! one right of the closed remote vocabulary from a source address. Only the bus seam is answered: the
//! kernel `sender_service_id` must be dsoftbusd's, and that id must hold `policy.delegate`. There is no
//! init-privileged bypass and no SID alias (`test_reject_remote_eval_from_non_bus_sender`). The decision
//! is `remote_rights::evaluate` (the file the host `policy` crate compiles) over the build-time
//! `REMOTE_ENTRIES`. Deny by default. Side-effect free; the deny audit line is os_lite's (`audit_os`).
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use nexus_abi::policyd::{
    decode_remote_eval_v2, MAX_REMOTE_RIGHT_BYTES, OP_REMOTE_EVAL, REMOTE_PEER_ID_BYTES,
    STATUS_ALLOW, STATUS_DENY, STATUS_MALFORMED,
};
use nexus_sel::Policy;

use crate::lite_protocol::{rsp_v2, FrameOut};
use crate::remote_rights::{
    evaluate, is_remote_id, right_bit, RemoteEntry, BUS_SEAM_SUBJECT, DELEGATE_CAP, REMOTE_ID_LEN,
    REMOTE_RIGHTS,
};

mod policy_table {
    include!(concat!(env!("OUT_DIR"), "/policy_table.rs"));
}

// The wire bounds and the decision's bounds are one pair of numbers.
const _: () = assert!(REMOTE_PEER_ID_BYTES == REMOTE_ID_LEN);
const _: () = assert!(MAX_REMOTE_RIGHT_BYTES == crate::remote_rights::MAX_REMOTE_RIGHT_BYTES);

/// Whether `sender_service_id` is the bus seam: dsoftbusd's kernel id, holding `policy.delegate`.
#[must_use]
pub fn is_bus_seam(policy: &Policy<'_>, sender_service_id: u64) -> bool {
    sender_service_id == nexus_abi::service_id_from_name(BUS_SEAM_SUBJECT.as_bytes())
        && policy.allows(sender_service_id, DELEGATE_CAP)
}

/// `OP_REMOTE_EVAL` against the compiled policy.
pub fn handle_remote_eval(policy: &Policy<'_>, frame: &[u8], sender_service_id: u64) -> FrameOut {
    handle_remote_eval_in(policy, policy_table::REMOTE_ENTRIES, frame, sender_service_id)
}

/// `OP_REMOTE_EVAL` against `entries`. A frame that does not decode is MALFORMED. A sender other than
/// the bus seam gets DENY before the peer or the right is read. A malformed id is MALFORMED. Everything
/// else is the decision: ALLOW only for an explicit grant.
pub fn handle_remote_eval_in(
    policy: &Policy<'_>,
    entries: &[RemoteEntry],
    frame: &[u8],
    sender_service_id: u64,
) -> FrameOut {
    let Some((nonce, peer, source_be, right)) = decode_remote_eval_v2(frame) else {
        return rsp_v2(OP_REMOTE_EVAL, 0, STATUS_MALFORMED);
    };
    if !is_bus_seam(policy, sender_service_id) {
        return rsp_v2(OP_REMOTE_EVAL, nonce, STATUS_DENY);
    }
    if !is_remote_id(peer) {
        return rsp_v2(OP_REMOTE_EVAL, nonce, STATUS_MALFORMED);
    }
    let verdict = evaluate(entries, peer, right, source_be.to_be_bytes());
    rsp_v2(OP_REMOTE_EVAL, nonce, if verdict.is_allow() { STATUS_ALLOW } else { STATUS_DENY })
}

/// The audit fields of a request: the peer id only if well-formed, the right only if it is a
/// vocabulary name. Bytes from the sender never reach the audit record otherwise.
#[must_use]
pub fn audit_fields(frame: &[u8]) -> (Option<&[u8]>, Option<&'static str>) {
    let Some((_, peer, _, right)) = decode_remote_eval_v2(frame) else {
        return (None, None);
    };
    let peer = is_remote_id(peer).then_some(peer);
    let right = right_bit(right).map(|bit| REMOTE_RIGHTS[bit.trailing_zeros() as usize]);
    (peer, right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_sel::PolicyEntry;

    const NODE_A: &str = "09ee9c8422b722a17561fdfdc083233e";
    const NODE_B: &str = "a553711bcdb14e7e9dbfbcddc358a54d";
    const IN_NET: [u8; 4] = [10, 42, 0, 15];

    fn sid(name: &str) -> u64 {
        nexus_abi::service_id_from_name(name.as_bytes())
    }

    fn frame(nonce: u32, peer: &str, right: &str, source: [u8; 4]) -> ([u8; 128], usize) {
        let mut buf = [0u8; 128];
        let n = nexus_abi::policyd::encode_remote_eval_v2(
            nonce,
            peer.as_bytes(),
            u32::from_be_bytes(source),
            right.as_bytes(),
            &mut buf,
        )
        .expect("encodable");
        (buf, n)
    }

    fn status(out: FrameOut) -> (u32, u8) {
        let s = out.as_slice();
        assert_eq!(s[3], OP_REMOTE_EVAL | 0x80);
        (u32::from_le_bytes([s[4], s[5], s[6], s[7]]), s[8])
    }

    /// The host loader's rows as this crate's runtime rows (the same file, compiled twice).
    fn rows(host: Vec<nexus_policy::remote_rights::RemoteEntry>) -> Vec<RemoteEntry> {
        host.into_iter().map(|e| RemoteEntry { id: e.id, allow: e.allow, cidr: e.cidr }).collect()
    }

    fn shipped() -> nexus_policy::PolicyTree {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../policies");
        nexus_policy::PolicyTree::load_root(&root).expect("shipped policy")
    }

    /// The remote table of the 2-VM lane's image: the shipped policy (no remote principal) and
    /// the lane's overlay — synthetic ids of fixed QEMU MACs.
    fn lane_table() -> Vec<RemoteEntry> {
        let overlay = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../policies/overlays/os2vm-remotes.toml");
        rows(shipped().policy().remote_entries_with_overlay(&overlay).expect("the lane's overlay"))
    }

    fn ask(policy: &Policy<'_>, sender: u64, peer: &str, right: &str, src: [u8; 4]) -> u8 {
        let (buf, n) = frame(7, peer, right, src);
        let table = lane_table();
        let (nonce, st) = status(handle_remote_eval_in(policy, &table, &buf[..n], sender));
        assert_eq!(nonce, 7);
        st
    }

    #[test]
    fn test_reject_remote_eval_from_non_bus_sender() {
        let seam = sid("dsoftbusd");
        let entries = [
            PolicyEntry { service_id: seam, capabilities: &["ipc.core", "policy.delegate"] },
            PolicyEntry { service_id: sid("netstackd"), capabilities: &["policy.delegate"] },
            PolicyEntry { service_id: sid("init-lite"), capabilities: &["policy.delegate"] },
            PolicyEntry { service_id: sid("selftest-client"), capabilities: &["ipc.core"] },
        ];
        let policy = Policy::new(&entries);
        // The seam itself is answered (the shipped pin of node A).
        assert_eq!(ask(&policy, seam, NODE_A, "bus.peer", IN_NET), STATUS_ALLOW);
        // Other delegates, the privileged proxy, an ordinary client, an unattributed sender: DENY.
        for sender in [sid("netstackd"), sid("init-lite"), sid("selftest-client"), 0, seam ^ 1] {
            assert_eq!(ask(&policy, sender, NODE_A, "bus.peer", IN_NET), STATUS_DENY);
        }
        // dsoftbusd's id without `policy.delegate` is not the seam either.
        let no_delegate = [PolicyEntry { service_id: seam, capabilities: &["ipc.core"] }];
        assert_eq!(ask(&Policy::new(&no_delegate), seam, NODE_A, "bus.peer", IN_NET), STATUS_DENY);
        // A non-seam sender learns nothing about the id: a malformed id is DENY, not MALFORMED.
        let bad = "ZZee9c8422b722a17561fdfdc083233e";
        assert_eq!(ask(&policy, sid("netstackd"), bad, "bus.peer", IN_NET), STATUS_DENY);
    }

    #[test]
    fn test_reject_unknown_remote_principal_and_cidr_at_the_op() {
        let seam = sid("dsoftbusd");
        let entries = [PolicyEntry { service_id: seam, capabilities: &["policy.delegate"] }];
        let policy = Policy::new(&entries);
        let stranger = "00000000000000000000000000000000";
        assert_eq!(ask(&policy, seam, stranger, "bus.peer", IN_NET), STATUS_DENY);
        assert_eq!(ask(&policy, seam, NODE_A, "bus.peer", [10, 43, 0, 15]), STATUS_DENY);
        assert_eq!(ask(&policy, seam, NODE_A, "ipc.core", IN_NET), STATUS_DENY);
        // The asymmetric pins: B holds no obs right, A holds both.
        assert_eq!(ask(&policy, seam, NODE_B, "obs.logs.read", IN_NET), STATUS_DENY);
        assert_eq!(ask(&policy, seam, NODE_B, "remote.bus.diag", IN_NET), STATUS_ALLOW);
        assert_eq!(ask(&policy, seam, NODE_A, "obs.metrics.read", IN_NET), STATUS_ALLOW);
        // A malformed id from the seam is MALFORMED (never a lookup).
        let upper = NODE_A.to_ascii_uppercase();
        assert_eq!(ask(&policy, seam, &upper, "bus.peer", IN_NET), STATUS_MALFORMED);
    }

    #[test]
    fn test_reject_malformed_remote_eval_frames() {
        let seam = sid("dsoftbusd");
        let entries = [PolicyEntry { service_id: seam, capabilities: &["policy.delegate"] }];
        let policy = Policy::new(&entries);
        let (buf, n) = frame(9, NODE_A, "bus.peer", IN_NET);
        // Truncated, trailing byte, wrong peer length, empty right, oversized right.
        let mut long = [0u8; 160];
        long[..n].copy_from_slice(&buf[..n]);
        for bad in [&buf[..n - 1], &long[..n + 1], &buf[..8]] {
            assert_eq!(status(handle_remote_eval(&policy, bad, seam)).1, STATUS_MALFORMED);
        }
        let mut short_peer = buf;
        short_peer[8] = 31; // peer_len
        assert_eq!(status(handle_remote_eval(&policy, &short_peer[..n], seam)).1, STATUS_MALFORMED);
        let mut empty = [0u8; 128];
        empty[..n - 8].copy_from_slice(&buf[..n - 8]);
        empty[n - 9] = 0; // right_len = 0, right dropped
        assert_eq!(status(handle_remote_eval(&policy, &empty[..n - 8], seam)).1, STATUS_MALFORMED);
        assert!(nexus_abi::policyd::encode_remote_eval_v2(
            1,
            NODE_A.as_bytes(),
            0,
            &[b'a'; 33],
            &mut [0u8; 128]
        )
        .is_none());
    }

    /// dsoftbusd's client helper (`nexus_ipc::policyd`) speaks this op: encode → handle → decide.
    #[test]
    fn client_helper_round_trips_through_the_op() {
        use nexus_ipc::policyd::{
            decode_status_v2, encode_remote_eval, remote_admits, REMOTE_EVAL_FRAME_BYTES,
        };
        let seam = sid("dsoftbusd");
        let entries = [PolicyEntry { service_id: seam, capabilities: &["policy.delegate"] }];
        let policy = Policy::new(&entries);
        let decide = |peer: &str, right: &[u8], sender: u64| {
            let mut buf = [0u8; REMOTE_EVAL_FRAME_BYTES];
            let peer: &[u8; REMOTE_ID_LEN] = peer.as_bytes().try_into().expect("32 bytes");
            let n = encode_remote_eval(42, peer, right, IN_NET, &mut buf).expect("encodable");
            let out = handle_remote_eval_in(&policy, &lane_table(), &buf[..n], sender);
            remote_admits(decode_status_v2(out.as_slice(), OP_REMOTE_EVAL, 42))
        };
        assert!(decide(NODE_A, b"obs.logs.read", seam));
        assert!(!decide(NODE_B, b"obs.logs.read", seam));
        assert!(!decide(NODE_A, b"obs.logs.read", sid("netstackd")));
        let longest = REMOTE_RIGHTS.iter().map(|r| r.len()).max().unwrap_or(0);
        assert!(longest <= MAX_REMOTE_RIGHT_BYTES);
        assert!(!remote_admits(None) && !remote_admits(Some(STATUS_MALFORMED)));
    }

    #[test]
    fn audit_fields_carry_only_well_formed_values() {
        let (buf, n) = frame(1, NODE_A, "obs.logs.read", IN_NET);
        assert_eq!(audit_fields(&buf[..n]), (Some(NODE_A.as_bytes()), Some("obs.logs.read")));
        let (buf, n) = frame(1, "0123456789ABCDEF0123456789abcdef", "bus.peer\n", IN_NET);
        assert_eq!(audit_fields(&buf[..n]), (None, None));
        assert_eq!(audit_fields(b"PO"), (None, None));
    }

    /// The build-time table (policyd's build.rs) equals the host loader's view: the shipped policy,
    /// plus the remote overlay this build was given. Without one the table is EMPTY — an image
    /// built without `NEXUS_REMOTE_OVERLAY` admits no remote principal, whoever asks.
    #[test]
    fn compiled_remote_table_matches_the_host_loader() {
        let tree = shipped();
        let host = match option_env!("NEXUS_REMOTE_OVERLAY") {
            Some(path) if !path.is_empty() => rows(
                tree.policy()
                    .remote_entries_with_overlay(std::path::Path::new(path))
                    .expect("this build's overlay"),
            ),
            _ => {
                assert!(policy_table::REMOTE_ENTRIES.is_empty(), "no overlay, no remote principal");
                rows(tree.policy().remote_entries())
            }
        };
        let built = policy_table::REMOTE_ENTRIES;
        assert_eq!(host.len(), built.len());
        for (h, b) in host.iter().zip(built) {
            assert_eq!((h.id, h.allow, h.cidr), (b.id, b.allow, b.cidr));
        }
        // The op itself over the built table: nobody is admitted without an overlay.
        if built.is_empty() {
            let seam = sid("dsoftbusd");
            let entries = [PolicyEntry { service_id: seam, capabilities: &["policy.delegate"] }];
            let (buf, n) = frame(7, NODE_A, "bus.peer", IN_NET);
            let out = handle_remote_eval(&Policy::new(&entries), &buf[..n], seam);
            assert_eq!(status(out), (7, STATUS_DENY));
        }
    }
}
