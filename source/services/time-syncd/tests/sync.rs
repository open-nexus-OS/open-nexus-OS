// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! time-syncd's network-time machine (RFC-0131) driven event by event as the OS loop drives it:
//! nothing before an address, a name resolved before it is asked, one query out, a reply turned
//! into an offer to timed, strays ignored, a server's own refusal and kiss counted. Synthetic
//! addresses and times.

use time_sync::schedule::{Source, MIN_GAP_NS, REPLY_DEADLINE_NS};
use time_sync::server::DEFAULT_SERVER;
use time_sync::sntp::{ntp_stamp, Endpoint, Reject, PACKET_LEN};
use time_syncd::sync::{Action, Heard, Sync, RESOLVE_RETRY_NS};

const S: u64 = 1_000_000_000;
const LEASE: [u8; 4] = [192, 168, 1, 1];
const POOL: [u8; 4] = [10, 9, 8, 7];
const AT_LEASE: Endpoint = Endpoint { addr: LEASE, port: 123 };
/// 2026-12-16T00:00:00Z.
const SERVER_NS: u64 = 1_797_379_200 * S;

/// The server's reply to `packet`, answered at once (T2 = T3).
fn answer(packet: &[u8; PACKET_LEN]) -> [u8; PACKET_LEN] {
    let mut p = [0u8; PACKET_LEN];
    p[0] = 0b00_100_100;
    p[1] = 2;
    p[24..32].copy_from_slice(&packet[40..48]);
    p[32..40].copy_from_slice(&ntp_stamp(SERVER_NS).to_be_bytes());
    p[40..48].copy_from_slice(&ntp_stamp(SERVER_NS).to_be_bytes());
    p
}

fn sent(actions: &[Action]) -> Option<(Endpoint, [u8; PACKET_LEN])> {
    actions.iter().find_map(|a| match a {
        Action::Send { to, packet, .. } => Some((*to, *packet)),
        _ => None,
    })
}

fn resolve_tag(actions: &[Action], want: &str) -> Option<u32> {
    actions.iter().find_map(|a| match a {
        Action::Resolve { tag, name } if name == want => Some(*tag),
        _ => None,
    })
}

#[test]
fn nothing_goes_out_before_the_interface_has_an_address() {
    let mut sync = Sync::new();
    sync.set_setting(0, "10.0.2.2:12300");
    assert_eq!(sync.deadline(), None);
    assert_eq!(sync.poll(10 * S), []);
}

#[test]
fn a_lease_server_is_asked_and_its_answer_is_offered_to_timed() {
    let mut sync = Sync::new();
    sync.set_link(S, true, [LEASE, [0; 4]]);
    let actions = sync.poll(S);
    // The default's name is asked of the resolver; the lease's address needs nothing.
    assert!(resolve_tag(&actions, DEFAULT_SERVER).is_some());
    let (to, packet) = sent(&actions).expect("a query");
    assert_eq!(to, AT_LEASE);
    assert!(sync.waiting());
    assert_eq!(sync.deadline(), Some(S + REPLY_DEADLINE_NS));

    let t4 = S + 20_000_000;
    assert_eq!(sync.datagram(t4, AT_LEASE, &answer(&packet)), Heard::Sample(Source::Lease));
    let offered = sync.poll(t4);
    let Some(Action::Set { sample, .. }) = offered.first() else { panic!("an offer: {offered:?}") };
    assert_eq!((sample.epoch_ns, sample.mono_ns), (SERVER_NS + 10_000_000, t4));
    assert!(!sync.waiting());
    assert_eq!(sync.deadline(), Some(t4 + 16 * S), "the confirming query");
}

#[test]
fn the_default_is_asked_once_its_name_resolved() {
    let mut sync = Sync::new();
    sync.set_link(0, true, [[0; 4]; 2]);
    let actions = sync.poll(0);
    let tag = resolve_tag(&actions, DEFAULT_SERVER).expect("asked");
    assert_eq!(sent(&actions), None, "no address yet");
    assert_eq!(sync.deadline(), None);
    sync.resolved(S, tag, Some(POOL));
    let (to, _) = sent(&sync.poll(S)).expect("a query");
    assert_eq!(to, Endpoint { addr: POOL, port: 123 });
}

#[test]
fn a_failed_name_is_asked_again_after_the_retry() {
    let mut sync = Sync::new();
    sync.set_link(0, true, [[0; 4]; 2]);
    let tag = resolve_tag(&sync.poll(0), DEFAULT_SERVER).expect("asked");
    sync.resolved(S, tag, None);
    assert_eq!(sync.deadline(), Some(S + RESOLVE_RETRY_NS));
    assert_eq!(sync.poll(S + RESOLVE_RETRY_NS - 1), []);
    assert!(resolve_tag(&sync.poll(S + RESOLVE_RETRY_NS), DEFAULT_SERVER).is_some());
}

#[test]
fn test_reject_stray_datagrams_leave_the_query_out() {
    let mut sync = Sync::new();
    sync.set_link(0, true, [LEASE, [0; 4]]);
    let (_, packet) = sent(&sync.poll(0)).expect("a query");
    let reply = answer(&packet);
    let mut foreign = reply;
    foreign[31] ^= 1;
    let mut forged_kiss = foreign;
    forged_kiss[1] = 0;
    forged_kiss[12..16].copy_from_slice(b"DENY");
    let other = Endpoint { addr: [192, 168, 1, 66], port: 123 };
    assert_eq!(sync.datagram(S / 10, other, &reply), Heard::Stray);
    assert_eq!(sync.datagram(S / 10, AT_LEASE, &foreign), Heard::Stray);
    assert_eq!(sync.datagram(S / 10, AT_LEASE, &forged_kiss), Heard::Stray);
    assert_eq!(sync.datagram(S / 10, AT_LEASE, &reply[..47]), Heard::Stray);
    assert!(sync.waiting(), "still the one query out");
    // The real answer still counts.
    assert_eq!(sync.datagram(S / 5, AT_LEASE, &reply), Heard::Sample(Source::Lease));
}

#[test]
fn test_reject_unsolicited_reply_is_a_stray() {
    let mut sync = Sync::new();
    sync.set_link(0, true, [LEASE, [0; 4]]);
    let (_, packet) = sent(&sync.poll(0)).expect("a query");
    let reply = answer(&packet);
    assert_eq!(sync.datagram(S / 10, AT_LEASE, &reply), Heard::Sample(Source::Lease));
    // The same reply again: no query is out.
    assert_eq!(sync.datagram(S / 5, AT_LEASE, &reply), Heard::Stray);
}

#[test]
fn a_servers_own_kiss_counts_and_the_next_candidate_is_asked() {
    let mut sync = Sync::new();
    sync.set_setting(0, "192.168.1.2");
    sync.set_link(0, true, [LEASE, [0; 4]]);
    let (to, packet) = sent(&sync.poll(0)).expect("a query");
    assert_eq!(to, Endpoint { addr: [192, 168, 1, 2], port: 123 });
    let mut kiss = answer(&packet);
    kiss[1] = 0;
    kiss[12..16].copy_from_slice(b"DENY");
    assert!(matches!(sync.datagram(S / 10, to, &kiss), Heard::Refused(Reject::KissOfDeath(_))));
    let (next, _) = sent(&sync.poll(S / 10)).expect("the next candidate");
    assert_eq!(next, AT_LEASE);
}

#[test]
fn a_silent_server_expires_and_the_next_is_asked() {
    let mut sync = Sync::new();
    sync.set_setting(0, "192.168.1.2");
    sync.set_link(0, true, [LEASE, [0; 4]]);
    let _ = sync.poll(0);
    let (next, _) = sent(&sync.poll(REPLY_DEADLINE_NS)).expect("rotated");
    assert_eq!(next, AT_LEASE);
}

#[test]
fn losing_the_address_stops_everything_and_its_return_asks_again() {
    let mut sync = Sync::new();
    sync.set_link(0, true, [LEASE, [0; 4]]);
    let _ = sync.poll(0);
    sync.set_link(S, false, [LEASE, [0; 4]]);
    assert!(!sync.waiting());
    assert_eq!(sync.deadline(), None);
    assert_eq!(sync.poll(30 * S), []);
    sync.set_link(31 * S, true, [LEASE, [0; 4]]);
    let actions = sync.poll(31 * S);
    assert!(resolve_tag(&actions, DEFAULT_SERVER).is_some(), "names asked again");
    assert_eq!(sent(&actions).map(|(to, _)| to), Some(AT_LEASE));
}

#[test]
fn a_new_setting_keeps_the_gap_to_a_server_just_asked() {
    let mut sync = Sync::new();
    sync.set_link(0, true, [LEASE, [0; 4]]);
    let (_, packet) = sent(&sync.poll(0)).expect("a query");
    let _ = sync.datagram(S / 10, AT_LEASE, &answer(&packet));
    // The user names the same server: no second query to it within 15 s.
    sync.set_setting(S, "192.168.1.1");
    assert_eq!(sync.deadline(), Some(MIN_GAP_NS));
}
