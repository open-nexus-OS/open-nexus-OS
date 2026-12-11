// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Contract tests for dsoftbusd's local API (RFC-0128 §7): every op decodes from its
//! documented wire, malformed frames are refused with a typed status, answers carry the
//! documented header, and the table of pending calls never holds more than 16 (the 17th is
//! refused, nothing grows).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 6 tests
//!
//! TEST_SCOPE:
//!   - Decode of every op (round trip against the documented bytes)
//!   - Malformed / oversized / unknown frames → MALFORMED / UNSUPPORTED
//!   - Answer header and the REFUSED reason byte
//!   - Pending table bound (16) and reuse
//!
//! TEST_SCENARIOS:
//!   - every_op_decodes_from_its_documented_wire()
//!   - test_reject_malformed_local_frames()
//!   - test_reject_oversized_inner_frames_and_names()
//!   - test_reject_unknown_op_or_version()
//!   - answers_carry_the_documented_header()
//!   - test_reject_seventeenth_pending_call()
//!
//! DEPENDENCIES:
//!   - ../src/os/local_api.rs (via #[path])
//!
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md
extern crate alloc;

#[path = "../src/os/local_api.rs"]
mod local_api;

use local_api::{decode, op, status, LocalRequest, Pending, Remote, Reply, MAX_INNER, MAX_PENDING};

fn frame(opc: u8, body: &[u8]) -> Vec<u8> {
    let mut f = vec![b'D', b'S', 2, opc];
    f.extend_from_slice(body);
    f
}

fn inner(peer: u8, bytes: &[u8]) -> Vec<u8> {
    let mut b = vec![peer];
    b.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    b.extend_from_slice(bytes);
    b
}

#[test]
fn every_op_decodes_from_its_documented_wire() {
    assert_eq!(decode(&frame(op::PEERS, &[])), Ok(LocalRequest::Peers));
    assert_eq!(decode(&frame(op::STATS, &[])), Ok(LocalRequest::Stats));
    assert_eq!(decode(&frame(op::LOG_PROBE, &[])), Ok(LocalRequest::LogProbe));
    assert_eq!(
        decode(&frame(op::RESOLVE, &[1, 7, b'p', b'o', b'l', b'i', b'c', b'y', b'd'])),
        Ok(LocalRequest::Call { peer: 1, remote: Remote::Resolve, frame: b"policyd" })
    );
    assert_eq!(
        decode(&frame(op::BUNDLE_LIST, &[0])),
        Ok(LocalRequest::Call { peer: 0, remote: Remote::BundleList, frame: &[] })
    );
    for (opc, remote) in [
        (op::PKGFS, Remote::Pkgfs),
        (op::STATEFS, Remote::Statefs),
        (op::OBS_LOGS, Remote::ObsLogs),
        (op::OBS_METRICS, Remote::ObsMetrics),
    ] {
        let f = frame(opc, &inner(2, b"abc"));
        assert_eq!(decode(&f), Ok(LocalRequest::Call { peer: 2, remote, frame: b"abc" }));
    }
    let mut diag = vec![3];
    diag.extend_from_slice(&262_144u32.to_le_bytes());
    assert_eq!(decode(&frame(op::DIAG, &diag)), Ok(LocalRequest::Diag { peer: 3, bytes: 262_144 }));
    assert_eq!(decode(&frame(op::PING, &[4])), Ok(LocalRequest::Ping { peer: 4 }));
    assert_eq!(
        decode(&frame(op::TRACE, &[0, 1, 3, b's', b'v', b'c'])),
        Ok(LocalRequest::Trace { peer: 0, forced: true, name: b"svc" })
    );
}

#[test]
fn test_reject_malformed_local_frames() {
    for bad in [
        vec![],
        vec![b'D', b'S', 2],
        vec![b'X', b'S', 2, op::PEERS],
        frame(op::PEERS, &[0]),
        frame(op::BUNDLE_LIST, &[]),
        frame(op::BUNDLE_LIST, &[0, 0]),
        frame(op::PING, &[]),
        frame(op::RESOLVE, &[0]),
        frame(op::RESOLVE, &[0, 0]),
        frame(op::RESOLVE, &[0, 4, b'a']),
        frame(op::DIAG, &[0, 0, 0, 0, 0]),
        frame(op::DIAG, &[0, 1, 0, 0]),
        frame(op::TRACE, &[0, 2, 1, b'a']),
        frame(op::PKGFS, &[0, 0, 0]),
        frame(op::PKGFS, &[0, 3, 0, b'a']),
    ] {
        assert_eq!(decode(&bad), Err(status::MALFORMED), "{bad:?}");
    }
    // A diag transfer above 4 MiB is refused before anything is sent.
    let mut big = vec![0];
    big.extend_from_slice(&(4 * 1024 * 1024 + 1u32).to_le_bytes());
    assert_eq!(decode(&frame(op::DIAG, &big)), Err(status::MALFORMED));
}

#[test]
fn test_reject_oversized_inner_frames_and_names() {
    let over = vec![0u8; MAX_INNER + 1];
    assert_eq!(decode(&frame(op::STATEFS, &inner(0, &over))), Err(status::MALFORMED));
    let mut name = vec![0, 49];
    name.extend_from_slice(&[b'a'; 49]);
    assert_eq!(decode(&frame(op::RESOLVE, &name)), Err(status::MALFORMED));
    let at_bound = vec![0u8; MAX_INNER];
    assert!(decode(&frame(op::STATEFS, &inner(0, &at_bound))).is_ok());
}

#[test]
fn test_reject_unknown_op_or_version() {
    assert_eq!(decode(&frame(0x42, &[])), Err(status::UNSUPPORTED));
    assert_eq!(decode(&[b'D', b'S', 1, op::PEERS]), Err(status::UNSUPPORTED));
}

#[test]
fn answers_carry_the_documented_header() {
    let ok = Reply::new(op::PING, status::OK).u32(1500).u32(900).finish();
    assert_eq!(&ok[..5], &[b'D', b'S', 2, op::PING | 0x80, status::OK]);
    assert_eq!(ok.len(), 5 + 8);
    let refused = Reply::refused(op::OBS_LOGS, 2).finish();
    assert_eq!(refused, vec![b'D', b'S', 2, op::OBS_LOGS | 0x80, status::REFUSED, 2]);
    let sized = Reply::new(op::PKGFS, status::OK).sized(b"PK").finish();
    assert_eq!(&sized[5..], &[2, 0, b'P', b'K']);
    let trace = Reply::new(op::TRACE, status::OK).u8(0).u32(7).u64(1).u64(2).finish();
    assert_eq!(trace.len(), 5 + 1 + 4 + 8 + 8);
    // The statuses are distinct wire values.
    let all = [
        status::OK,
        status::FAIL,
        status::BUSY,
        status::NO_PEER,
        status::MALFORMED,
        status::REFUSED,
        status::UNSUPPORTED,
    ];
    assert_eq!(all, [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(local_api::op_of(&[b'D', b'S', 2, op::DIAG]), op::DIAG);
    assert_eq!(local_api::op_of(&[]), 0);
}

#[test]
fn test_reject_seventeenth_pending_call() {
    let mut table: Pending<u32> = Pending::new();
    for n in 0..MAX_PENDING as u32 {
        assert!(table.insert(n).is_ok());
    }
    assert_eq!(table.insert(99), Err(99), "the 17th call is refused (BUSY), never stored");
    let picked = table.indices(|n| n % 2 == 0);
    assert_eq!(picked.iter().flatten().count(), MAX_PENDING / 2);
    let first = picked[0].unwrap();
    assert_eq!(table.take(first), Some(0));
    assert_eq!(table.take(first), None);
    assert!(table.get_mut(first).is_none());
    // The freed place is reused; the bound stays.
    assert_eq!(table.insert(7), Ok(first));
    assert_eq!(table.insert(8), Err(8));
}
