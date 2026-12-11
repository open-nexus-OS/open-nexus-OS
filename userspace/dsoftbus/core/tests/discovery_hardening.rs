// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Host proofs for the discovery/admission core (TASK-0030 P1, RFC-0128 §5): announce schedule,
//! TTL, backoff, the announce order, and the rejects — an unadmitted announce leaves no state; an
//! authenticated peer's address moves only by an authenticated handshake.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 14 tests
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use dsoftbus_core::discovery::{
    Admission, Admit, AnnounceOutcome, AuthReject, DeviceId, Discovery, Ipv4, Msg1Verdict,
    PeerAddr, Refusal, Upsert, ADMISSION_CACHE, MAX_ANNOUNCE_BYTES, MS, PEER_CAPACITY,
};
use nexus_discovery_packet::{encode_announce_v1, AnnounceV1};

const SEC: u64 = 1_000 * MS;
const IP_A: Ipv4 = [10, 42, 0, 11];
const IP_B: Ipv4 = [10, 42, 0, 12];
const IP_X: Ipv4 = [10, 42, 0, 66];
const PORT: u16 = 34567;

fn key(n: u8) -> [u8; 32] {
    [n; 32]
}

fn id(n: u8) -> DeviceId {
    DeviceId::from_static_key(&key(n))
}

fn announce_as(claimed: &str, k: [u8; 32]) -> Vec<u8> {
    encode_announce_v1(&AnnounceV1 {
        device_id: claimed.into(),
        port: PORT,
        noise_static: k,
        services: vec!["samgrd".into()],
    })
    .expect("encode announce")
}

fn announce(n: u8) -> Vec<u8> {
    announce_as(id(n).as_str(), key(n))
}

/// The injected admission authority: allows the listed ids, counts every question.
struct Acl {
    allowed: Vec<DeviceId>,
    asked: usize,
}

impl Acl {
    fn allowing(ns: &[u8]) -> Self {
        Self { allowed: ns.iter().map(|n| id(*n)).collect(), asked: 0 }
    }
}

impl Admission for Acl {
    fn decide(&mut self, id: &DeviceId, _from: Ipv4) -> Admit {
        self.asked += 1;
        if self.allowed.contains(id) {
            Admit::Allow
        } else {
            Admit::Deny
        }
    }
}

fn node() -> Discovery {
    Discovery::new(id(1), 0)
}

fn admitted(outcome: AnnounceOutcome) -> bool {
    matches!(outcome, AnnounceOutcome::Admitted { .. })
}

fn refused(outcome: AnnounceOutcome) -> Refusal {
    match outcome {
        AnnounceOutcome::Refused { reason, .. } => reason,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// No per-peer state of any kind.
fn assert_no_peer_state(d: &Discovery, now: u64) {
    assert_eq!(d.peers(now).count(), 0, "no peer entry");
    assert_eq!(d.msg1_sources(), 0, "no MSG1 slot");
    assert_eq!(d.cached_admissions(), 0, "no cached decision");
    assert_eq!(d.next_deadline().discovery, None, "no discovery deadline");
}

#[test]
fn announce_schedule_is_0_then_250ms_doubling_to_96s_then_every_96s() {
    let mut d = node();
    let mut times = Vec::new();
    for _ in 0..12 {
        let at = d.next_deadline().announce;
        if at > 0 {
            assert!(!d.on_deadline(at - 1).announce_due, "not before {at}");
        }
        assert!(d.on_deadline(at).announce_due);
        times.push(at / MS);
    }
    assert_eq!(
        times,
        [0, 250, 750, 1_750, 3_750, 7_750, 15_750, 31_750, 63_750, 127_750, 223_750, 319_750]
    );

    // An address change restarts the burst.
    let now = 400 * SEC;
    d.on_address_change(now);
    assert_eq!(d.next_deadline().announce, now);
    assert!(d.on_deadline(now).announce_due);
    assert_eq!(d.next_deadline().announce, now + 250 * MS);
}

#[test]
fn peer_ttl_expires_120s_after_the_last_admitted_announce() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2]);
    assert!(admitted(d.on_announce(0, IP_A, &announce(2), &mut acl)));
    assert_eq!(d.next_deadline().discovery, Some(120 * SEC));

    assert!(admitted(d.on_announce(60 * SEC, IP_A, &announce(2), &mut acl)));
    assert_eq!(d.next_deadline().discovery, Some(180 * SEC));
    assert!(d.peer(&id(2), 180 * SEC - 1).is_some());
    assert!(d.on_deadline(180 * SEC - 1).expired.is_empty());

    let ev = d.on_deadline(180 * SEC);
    assert_eq!(ev.expired, vec![id(2)]);
    assert!(d.peer(&id(2), 180 * SEC).is_none());
    assert_eq!(d.next_deadline().discovery, None);
}

#[test]
fn connect_backoff_doubles_from_1s_to_60s_and_an_announce_ends_the_wait() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2]);
    let mut now = 0;
    assert!(admitted(d.on_announce(now, IP_A, &announce(2), &mut acl)));
    let mut waits = Vec::new();
    for _ in 0..8 {
        let until = d.on_connect_failed(now, &id(2)).expect("peer present");
        waits.push((until - now) / SEC);
        assert_eq!(d.dial_target(&id(2), now), None, "no dial during the backoff");
        assert_eq!(
            d.next_deadline().discovery,
            Some(until),
            "backoff end is the earliest deadline"
        );
        let ev = d.on_deadline(until);
        assert_eq!(ev.dial_ready, vec![id(2)]);
        now = until;
        // Keep the peer alive past the 60 s steps.
        assert!(admitted(d.on_announce(now, IP_A, &announce(2), &mut acl)));
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);

    // A new announce is proof of life: it ends the wait early.
    let until = d.on_connect_failed(now, &id(2)).expect("peer present");
    assert!(until > now + SEC);
    assert_eq!(d.dial_target(&id(2), now + 1), None);
    assert!(admitted(d.on_announce(now + 1, IP_A, &announce(2), &mut acl)));
    assert_eq!(d.dial_target(&id(2), now + 1), Some(PeerAddr { ip: IP_A, port: PORT }));
}

#[test]
fn test_reject_stale_announce() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2]);
    assert!(admitted(d.on_announce(0, IP_A, &announce(2), &mut acl)));
    let stale = 120 * SEC;
    // Past its TTL the entry grants nothing, even before the deadline pass removed it.
    assert!(d.peer(&id(2), stale).is_none());
    assert_eq!(d.dial_target(&id(2), stale), None);
    assert_eq!(d.on_msg1(stale, IP_A), Msg1Verdict::RefusedUnadmitted);
    let auth = d.on_handshake_authenticated(stale, &key(2), PeerAddr { ip: IP_A, port: PORT });
    assert_eq!(auth, Err(AuthReject::Unlisted));
    assert_eq!(d.on_deadline(stale).expired, vec![id(2)]);
    // A fresh announce starts over as a new, unauthenticated entry.
    let again = d.on_announce(stale + 1, IP_A, &announce(2), &mut acl);
    assert!(matches!(again, AnnounceOutcome::Admitted { upsert: Upsert::Inserted { .. }, .. }));
}

#[test]
fn test_reject_unlisted_peer() {
    let mut d = node();
    let mut acl = Acl::allowing(&[]);
    let out = d.on_announce(0, IP_X, &announce(9), &mut acl);
    assert_eq!(out, AnnounceOutcome::Refused { reason: Refusal::Acl, device: Some(id(9)) });
    assert_eq!(acl.asked, 1);
    assert_no_peer_state(&d, 0);
    // No session state follows either: its MSG1 is refused, its handshake is unlisted.
    assert_eq!(d.on_msg1(0, IP_X), Msg1Verdict::RefusedUnadmitted);
    assert_eq!(
        d.on_handshake_authenticated(0, &key(9), PeerAddr { ip: IP_X, port: PORT }),
        Err(AuthReject::Unlisted)
    );
    assert_no_peer_state(&d, 0);
    // A Deny is not cached: the authority is asked again.
    let _ = d.on_announce(SEC, IP_X, &announce(9), &mut acl);
    assert_eq!(acl.asked, 2);
    assert_eq!(d.stats().refused_acl, 2);
}

#[test]
fn test_reject_announce_flood() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2]);
    assert!(admitted(d.on_announce(0, IP_A, &announce(2), &mut acl)));
    let t = 0;
    let mut rate_limited = 0;
    for _ in 0..40 {
        match d.on_announce(t, IP_X, &announce(9), &mut acl) {
            AnnounceOutcome::Refused { reason: Refusal::RateLimited, .. } => rate_limited += 1,
            AnnounceOutcome::Refused { reason: Refusal::Acl, .. } => {}
            other => panic!("flood must be refused, got {other:?}"),
        }
    }
    // Burst 20, one spent by the admitted peer: 19 reach admission, the rest is dropped unasked.
    assert_eq!(acl.asked, 1 + 19);
    assert_eq!(rate_limited, 40 - 19);
    assert_eq!(d.stats().refused_rate, rate_limited as u64);
    // The admitted peer is not evicted and no stranger holds state.
    assert_eq!(d.peers(t).map(|p| p.id).collect::<Vec<_>>(), vec![id(2)]);
    assert_eq!(d.msg1_sources(), 0);
    // The bucket refills on arrival (no deadline): a second later the admitted peer gets through.
    assert!(admitted(d.on_announce(t + SEC, IP_A, &announce(2), &mut acl)));
}

#[test]
fn test_reject_announce_id_not_key_fingerprint() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2, 3]);
    // Peer 3's id with peer 2's key, an upper-case id, a short id: none self-certifies.
    let upper = id(2).as_str().to_ascii_uppercase();
    for bytes in [
        announce_as(id(3).as_str(), key(2)),
        announce_as(&upper, key(2)),
        announce_as("node-a", key(2)),
    ] {
        let out = d.on_announce(0, IP_A, &bytes, &mut acl);
        assert_eq!(
            out,
            AnnounceOutcome::Refused { reason: Refusal::NotSelfCertified, device: None }
        );
    }
    assert_eq!(acl.asked, 0, "admission is never asked for an uncertified id");
    assert_eq!(d.stats().refused_self_cert, 3);
    assert_no_peer_state(&d, 0);
    // The fingerprint is 32 lowercase hex of BLAKE2s-256(key)[..16].
    assert_eq!(id(2).as_str().len(), 32);
    assert!(id(2).as_str().bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
}

#[test]
fn test_reject_msg1_from_unadmitted_source() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2]);
    assert_eq!(d.on_msg1(0, IP_X), Msg1Verdict::RefusedUnadmitted);
    assert_eq!(d.msg1_sources(), 0, "a stranger's MSG1 takes no slot");
    assert!(admitted(d.on_announce(0, IP_A, &announce(2), &mut acl)));
    assert_eq!(d.on_msg1(0, IP_X), Msg1Verdict::RefusedUnadmitted);
    // An admitted source: burst 3, then 1 per 10 s.
    for _ in 0..3 {
        assert_eq!(d.on_msg1(SEC, IP_A), Msg1Verdict::Accept);
    }
    assert_eq!(d.on_msg1(SEC, IP_A), Msg1Verdict::RateLimited);
    assert_eq!(d.on_msg1(11 * SEC - 1, IP_A), Msg1Verdict::RateLimited);
    assert_eq!(d.on_msg1(11 * SEC, IP_A), Msg1Verdict::Accept);
    assert_eq!(d.msg1_sources(), 1);
    assert_eq!(d.stats().msg1_refused_unadmitted, 2);
}

#[test]
fn test_reject_address_takeover_by_unauthenticated_announce() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2]);
    let at_a = PeerAddr { ip: IP_A, port: PORT };
    let at_x = PeerAddr { ip: IP_X, port: PORT };
    assert!(admitted(d.on_announce(0, IP_A, &announce(2), &mut acl)));
    assert_eq!(d.on_handshake_authenticated(0, &key(2), at_a), Ok(false));

    // Anyone can replay peer 2's announce from elsewhere; it self-certifies and is admitted, but
    // the bound address does not move — the new address is only a candidate dial hint.
    let out = d.on_announce(SEC, IP_X, &announce(2), &mut acl);
    assert_eq!(out, AnnounceOutcome::Admitted { device: id(2), upsert: Upsert::AddressCandidate });
    let p = d.peer(&id(2), SEC).expect("peer");
    assert_eq!((p.addr, p.candidate), (at_a, Some(at_x)));
    // A handshake from the candidate without peer 2's key authenticates someone else: unlisted.
    assert_eq!(d.on_handshake_authenticated(SEC, &key(9), at_x), Err(AuthReject::Unlisted));
    assert_eq!(d.peer(&id(2), SEC).expect("peer").addr, at_a);
    // The failed dial to the candidate disproves it; the bound address stays.
    let _ = d.on_connect_failed(SEC, &id(2));
    let p = d.peer(&id(2), SEC).expect("peer");
    assert_eq!((p.addr, p.candidate), (at_a, None));

    // Only a handshake authenticated from the new address moves it.
    let at_b = PeerAddr { ip: IP_B, port: PORT };
    assert!(matches!(
        d.on_announce(2 * SEC, IP_B, &announce(2), &mut acl),
        AnnounceOutcome::Admitted { .. }
    ));
    assert_eq!(d.peer(&id(2), 2 * SEC).expect("peer").addr, at_a);
    assert_eq!(d.on_handshake_authenticated(2 * SEC, &key(2), at_b), Ok(true));
    let p = d.peer(&id(2), 2 * SEC).expect("peer");
    assert_eq!((p.addr, p.candidate), (at_b, None));
}

#[test]
fn test_reject_oversize_discovery_packet() {
    let mut d = node();
    let mut acl = Acl::allowing(&[2]);
    let mut big = announce(2);
    big.resize(MAX_ANNOUNCE_BYTES + 1, 0);
    assert_eq!(refused(d.on_announce(0, IP_A, &big, &mut acl)), Refusal::Oversize);
    let truncated = &announce(2)[..20];
    assert_eq!(refused(d.on_announce(0, IP_A, truncated, &mut acl)), Refusal::Malformed);
    assert_eq!(refused(d.on_announce(0, IP_A, b"XXXX\x01", &mut acl)), Refusal::Malformed);
    assert_eq!(acl.asked, 0);
    assert_no_peer_state(&d, 0);
    // The parse comes before the bucket: refused garbage spent no token (20 admits still pass).
    for _ in 0..20 {
        assert!(admitted(d.on_announce(0, IP_A, &announce(2), &mut acl)));
    }
}

#[test]
fn admission_cache_keeps_only_allows_bounded_at_32() {
    let mut d = node();
    let allowed: Vec<u8> = (2..42).collect();
    let mut acl = Acl::allowing(&allowed);
    let mut now = 0;
    for n in &allowed {
        now += SEC;
        assert!(admitted(d.on_announce(now, IP_A, &announce(*n), &mut acl)));
    }
    assert_eq!(d.cached_admissions(), ADMISSION_CACHE);
    assert_eq!(d.peers(now).count(), PEER_CAPACITY, "the table degrades by eviction, never grows");
    // The most recent allow is cached: no second question.
    let asked = acl.asked;
    assert!(admitted(d.on_announce(now + SEC, IP_A, &announce(41), &mut acl)));
    assert_eq!(acl.asked, asked);
    // A cached allow does not extend to another source address (policyd's cidr check).
    assert!(admitted(d.on_announce(now + 2 * SEC, IP_B, &announce(41), &mut acl)));
    assert_eq!(acl.asked, asked + 1);
}

#[test]
fn full_table_evicts_the_peer_closest_to_expiry() {
    let mut d = node();
    let allowed: Vec<u8> = (2..19).collect();
    let mut acl = Acl::allowing(&allowed);
    for (i, n) in allowed.iter().take(PEER_CAPACITY).enumerate() {
        assert!(admitted(d.on_announce(i as u64 * SEC, IP_A, &announce(*n), &mut acl)));
    }
    let out = d.on_announce(30 * SEC, IP_B, &announce(18), &mut acl);
    assert_eq!(
        out,
        AnnounceOutcome::Admitted {
            device: id(18),
            upsert: Upsert::Inserted { evicted: Some(id(2)) }
        }
    );
}

#[test]
fn own_announce_is_ignored_and_the_lower_id_initiates() {
    let mut d = node();
    let mut acl = Acl::allowing(&[1, 2]);
    let out = d.on_announce(0, IP_A, &announce(1), &mut acl);
    assert_eq!(out, AnnounceOutcome::Refused { reason: Refusal::Own, device: Some(id(1)) });
    assert_eq!(acl.asked, 0);
    assert_eq!(d.initiates_to(&id(2)), id(1) < id(2));
    let other = Discovery::new(id(2), 0);
    assert_ne!(d.initiates_to(&id(2)), other.initiates_to(&id(1)), "exactly one side initiates");
}

#[test]
fn own_announce_packet_self_certifies() {
    let d = node();
    let bytes = d.announce_packet(PORT, &key(1), &["samgrd"]).expect("encode");
    let mut peer = Discovery::new(id(2), 0);
    let mut acl = Acl::allowing(&[1]);
    let out = peer.on_announce(0, IP_A, &bytes, &mut acl);
    assert_eq!(
        out,
        AnnounceOutcome::Admitted { device: id(1), upsert: Upsert::Inserted { evicted: None } }
    );
    assert_eq!(peer.dial_target(&id(1), 0), Some(PeerAddr { ip: IP_A, port: PORT }));
}
