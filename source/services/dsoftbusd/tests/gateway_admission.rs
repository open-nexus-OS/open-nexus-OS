// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The bus gateway's admission of one accepted stream (RFC-0128 §6/§7, ADR-0107,
//! D2.23) and the `bus/diag` sink (D2.25). The order is proven by recording which question
//! was asked: parity and name are checked before policyd is asked, the right before the obs
//! bucket, and every refusal carries its `rst_reason`.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 7 tests
//!
//! TEST_SCOPE:
//!   - Stream names: every service round-trips, foreign names are unknown
//!   - Admission order and its reasons (parity, unknown, acl, rate limit)
//!   - The rights table equals the closed remote vocabulary
//!   - The diag sink: any split verifies; a wrong byte or count is not ok
//!
//! TEST_SCENARIOS:
//!   - stream_names_round_trip_for_every_service()
//!   - test_reject_stream_of_the_wrong_parity_before_any_question()
//!   - test_reject_unknown_service_without_a_policy_question()
//!   - test_reject_stream_without_the_right()
//!   - test_reject_obs_stream_over_the_bucket()
//!   - rights_are_the_closed_remote_vocabulary()
//!   - diag_sink_verifies_the_pattern_in_any_split()
//!
//! DEPENDENCIES:
//!   - ../src/os/gateway/services.rs, ../src/os/gateway/diag.rs (via #[path])
//!
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md
extern crate alloc;

#[path = "../src/os/gateway/diag.rs"]
mod diag;
#[path = "../src/os/gateway/services.rs"]
mod services;

use std::cell::RefCell;

use dsoftbus_core::mux_v2::rst_reason;
use services::{admit_stream, parse_stream_name, stream_name, Service, MAX_REQUEST, SERVICES};

/// Runs the admission with recorded questions; `allowed`/`bucket` are the answers.
fn admit(
    sid: u32,
    opener_init: bool,
    name: &str,
    allowed: bool,
    bucket: bool,
) -> (Result<Service, (Option<Service>, u8)>, Vec<&'static str>) {
    let asked = RefCell::new(Vec::new());
    let r = admit_stream(
        sid,
        opener_init,
        name,
        |_| {
            asked.borrow_mut().push("policyd");
            allowed
        },
        || {
            asked.borrow_mut().push("bucket");
            bucket
        },
    );
    (r, asked.into_inner())
}

#[test]
fn stream_names_round_trip_for_every_service() {
    for (n, s) in SERVICES.into_iter().enumerate() {
        let name = stream_name(s, n as u32 * 0x1f + 1);
        assert_eq!(parse_stream_name(&name), Some(s), "{name}");
    }
    assert_eq!(stream_name(Service::ObsLogs, 0x2a), "obs/logs#2a");
    assert!(MAX_REQUEST >= 1024);
}

#[test]
fn test_reject_stream_of_the_wrong_parity_before_any_question() {
    // The initiator opens odd ids; an even id from it (or an odd one from the responder) is
    // refused without asking anyone.
    let (r, asked) = admit(2, true, "samgr#1", true, true);
    assert_eq!(r, Err((None, rst_reason::PROTOCOL)));
    assert!(asked.is_empty());
    let (r, asked) = admit(3, false, "samgr#1", true, true);
    assert_eq!(r, Err((None, rst_reason::PROTOCOL)));
    assert!(asked.is_empty());
    assert_eq!(admit(3, true, "samgr#1", true, true).0, Ok(Service::Samgr));
    assert_eq!(admit(4, false, "samgr#1", true, true).0, Ok(Service::Samgr));
}

#[test]
fn test_reject_unknown_service_without_a_policy_question() {
    for name in
        ["", "samgr", "samgr#", "samgr#xyz", "samgr#123456789", "shell#1", "obs#1", "obs/logs/x#1"]
    {
        let (r, asked) = admit(1, true, name, true, true);
        assert_eq!(r, Err((None, rst_reason::UNKNOWN_SERVICE)), "{name}");
        assert!(asked.is_empty(), "{name}");
    }
}

#[test]
fn test_reject_stream_without_the_right() {
    for s in SERVICES {
        let (r, asked) = admit(1, true, &stream_name(s, 1), false, true);
        assert_eq!(r, Err((Some(s), rst_reason::ACL)));
        // The bucket is not touched for a principal without the right.
        assert_eq!(asked, vec!["policyd"]);
    }
}

#[test]
fn test_reject_obs_stream_over_the_bucket() {
    for s in [Service::ObsLogs, Service::ObsMetrics] {
        let (r, asked) = admit(1, true, &stream_name(s, 9), true, false);
        assert_eq!(r, Err((Some(s), rst_reason::RATE_LIMIT)));
        assert_eq!(asked, vec!["policyd", "bucket"]);
    }
    // Non-obs streams never take a token.
    let (r, asked) = admit(1, true, "bus/diag#1", true, false);
    assert_eq!(r, Ok(Service::Diag));
    assert_eq!(asked, vec!["policyd"]);
}

#[test]
fn rights_are_the_closed_remote_vocabulary() {
    let rights: Vec<&[u8]> = SERVICES.iter().map(|s| s.right()).collect();
    for want in [
        &b"remote.samgr.resolve"[..],
        b"remote.bundle.list",
        b"remote.pkgfs.read",
        b"remote.statefs.shared",
        b"remote.bus.diag",
        b"obs.logs.read",
        b"obs.metrics.read",
    ] {
        assert!(rights.contains(&want), "{}", String::from_utf8_lossy(want));
    }
    assert_eq!(rights.len(), 7);
    assert!(SERVICES.iter().all(|s| s.rate_limited() == s.prefix().starts_with("obs/")));
}

#[test]
fn diag_sink_verifies_the_pattern_in_any_split() {
    let n = 1000u32;
    let mut stream = n.to_le_bytes().to_vec();
    stream.extend((0..n).map(diag::pattern_byte));
    for split in [1usize, 3, 4, 5, 251, 999] {
        let mut sink = diag::Sink::new();
        for chunk in stream.chunks(split) {
            sink.feed(chunk);
        }
        assert_eq!(diag::decode_answer(&sink.answer()), Some((n, true)), "split {split}");
    }
    // A wrong byte, a short stream, a long stream: counted, not ok.
    let mut bad = stream.clone();
    bad[100] ^= 1;
    let mut sink = diag::Sink::new();
    sink.feed(&bad);
    assert_eq!(diag::decode_answer(&sink.answer()), Some((n, false)));
    let mut short = diag::Sink::new();
    short.feed(&stream[..stream.len() - 1]);
    assert_eq!(diag::decode_answer(&short.answer()), Some((n - 1, false)));
    let mut long = diag::Sink::new();
    long.feed(&stream);
    long.feed(&[diag::pattern_byte(n)]);
    assert_eq!(diag::decode_answer(&long.answer()), Some((n + 1, false)));
    assert_eq!(diag::decode_answer(&[0, 0, 0, 0, 2]), None);
    assert_eq!(diag::decode_answer(&[0, 0, 0]), None);
    assert_eq!(diag::ANSWER_LEN, 5);
}
