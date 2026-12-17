// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The SNTP subset of RFC-0131 against fixed packets: the request bytes, a server reply turned
//! into the exact pair and uncertainty, the 2036 era, and one `test_reject_sntp_*` per check.
//! All times are synthetic.

use time_sync::sntp::{
    ntp_stamp, parse, request, unix_ns, Endpoint, Kiss, Query, Reject, Sample, PACKET_LEN,
    REQUEST_FIRST,
};

const NONCE: u64 = 0x0123_4567_89ab_cdef;
const SERVER: Endpoint = Endpoint { addr: [192, 168, 1, 1], port: 123 };
/// A synthetic server time: 2026-12-16T00:00:00Z.
const T2_NS: u64 = 1_797_379_200 * 1_000_000_000;
/// Half a second later (a fraction that converts exactly both ways).
const T3_NS: u64 = T2_NS + 500_000_000;
const T1_MONO: u64 = 1_000_000_000;
/// The round trip: the server's half second plus 30 ms on the wire.
const T4_MONO: u64 = T1_MONO + 530_000_000;
/// 1/16 s as 16.16: 62.5 ms.
const DISPERSION: u32 = 0x0000_1000;

fn reply() -> [u8; PACKET_LEN] {
    let mut p = [0u8; PACKET_LEN];
    p[0] = 0b00_100_100; // LI 0, VN 4, mode 4
    p[1] = 2; // stratum
    p[4..8].copy_from_slice(&0x0000_0800u32.to_be_bytes()); // root delay 1/32 s
    p[8..12].copy_from_slice(&DISPERSION.to_be_bytes());
    p[12..16].copy_from_slice(b"GPS\0");
    p[24..32].copy_from_slice(&NONCE.to_be_bytes()); // origin = our transmit
    p[32..40].copy_from_slice(&ntp_stamp(T2_NS).to_be_bytes());
    p[40..48].copy_from_slice(&ntp_stamp(T3_NS).to_be_bytes());
    p
}

fn query() -> Query {
    Query { to: SERVER, nonce: NONCE, t1_mono_ns: T1_MONO }
}

fn with(edit: impl FnOnce(&mut [u8; PACKET_LEN])) -> [u8; PACKET_LEN] {
    let mut p = reply();
    edit(&mut p);
    p
}

fn rejected(packet: &[u8]) -> Reject {
    query().accept(SERVER, packet, T4_MONO).expect_err("refused")
}

#[test]
fn the_request_is_a_client_packet_carrying_the_nonce() {
    let packet = request(NONCE);
    assert_eq!(packet[0], REQUEST_FIRST);
    assert_eq!(packet[0], 0x23);
    assert_eq!(&packet[40..48], &NONCE.to_be_bytes());
    assert!(packet[1..40].iter().all(|b| *b == 0), "every other byte zero");
}

#[test]
fn a_reply_is_the_pair_of_the_server_time_and_the_arrival_instant() {
    let sample = query().accept(SERVER, &reply(), T4_MONO).expect("accepted");
    // delay = 530 ms − 500 ms = 30 ms; epoch = T3 + 15 ms; uncertainty = 15 ms + 62.5 ms.
    assert_eq!(
        sample,
        Sample { epoch_ns: T3_NS + 15_000_000, mono_ns: T4_MONO, uncertainty_ns: 77_500_000 }
    );
}

#[test]
fn a_reply_longer_than_48_bytes_is_read_over_its_first_48() {
    let mut long = [0u8; 68];
    long[..PACKET_LEN].copy_from_slice(&reply());
    assert!(query().accept(SERVER, &long, T4_MONO).is_ok());
}

#[test]
fn the_2036_era_reads_as_after_2036() {
    // 2040-01-01: its NTP seconds wrap below 2^31 (era 1).
    let unix = 2_208_988_800u64 * 1_000_000_000;
    let stamp = ntp_stamp(unix);
    assert!(stamp >> 32 < 0x8000_0000, "era 1 on the wire");
    assert_eq!(unix_ns(stamp), unix);
    assert_eq!(unix_ns(ntp_stamp(T3_NS)), T3_NS);
}

#[test]
fn test_reject_sntp_short() {
    assert_eq!(rejected(&reply()[..47]), Reject::Short);
    assert_eq!(rejected(&[]), Reject::Short);
}

#[test]
fn test_reject_sntp_from_other_address() {
    let other = Endpoint { addr: [192, 168, 1, 2], port: 123 };
    assert_eq!(query().accept(other, &reply(), T4_MONO), Err(Reject::FromOtherAddress));
    let other_port = Endpoint { port: 1123, ..SERVER };
    assert_eq!(query().accept(other_port, &reply(), T4_MONO), Err(Reject::FromOtherAddress));
}

#[test]
fn test_reject_sntp_mode_not_server() {
    assert_eq!(rejected(&with(|p| p[0] = 0b00_100_011)), Reject::ModeNotServer);
    assert_eq!(rejected(&with(|p| p[0] = 0b00_100_101)), Reject::ModeNotServer);
}

#[test]
fn test_reject_sntp_version() {
    assert_eq!(rejected(&with(|p| p[0] = 0b00_010_100)), Reject::Version);
    assert_eq!(rejected(&with(|p| p[0] = 0b00_101_100)), Reject::Version);
    assert!(query().accept(SERVER, &with(|p| p[0] = 0b00_011_100), T4_MONO).is_ok(), "v3 ok");
}

#[test]
fn test_reject_sntp_leap_unsynchronized() {
    assert_eq!(rejected(&with(|p| p[0] = 0b11_100_100)), Reject::LeapUnsynchronized);
}

#[test]
fn test_reject_sntp_kiss_of_death() {
    let kiss = |code: &[u8; 4]| {
        rejected(&with(|p| {
            p[1] = 0;
            p[12..16].copy_from_slice(code);
        }))
    };
    assert_eq!(kiss(b"RATE"), Reject::KissOfDeath(Kiss::Rate));
    assert_eq!(kiss(b"DENY"), Reject::KissOfDeath(Kiss::Deny));
    assert_eq!(kiss(b"RSTR"), Reject::KissOfDeath(Kiss::Deny));
    assert_eq!(kiss(b"INIT"), Reject::KissOfDeath(Kiss::Other));
}

#[test]
fn test_reject_sntp_kiss_with_a_foreign_origin_is_no_kiss() {
    // A forged DENY from off the path does not know the nonce: it is a stray, not a kiss, and
    // never counts against the server.
    let forged = with(|p| {
        p[1] = 0;
        p[12..16].copy_from_slice(b"DENY");
        p[31] ^= 1;
    });
    let why = rejected(&forged);
    assert_eq!(why, Reject::WrongOrigin);
    assert!(!why.from_the_server());
    assert!(Reject::KissOfDeath(Kiss::Deny).from_the_server());
    assert!(Reject::DelayOverBound.from_the_server());
    assert!(!Reject::FromOtherAddress.from_the_server());
}

#[test]
fn test_reject_sntp_bad_stratum() {
    assert_eq!(rejected(&with(|p| p[1] = 16)), Reject::BadStratum);
    assert!(query().accept(SERVER, &with(|p| p[1] = 15), T4_MONO).is_ok(), "15 ok");
}

#[test]
fn test_reject_sntp_zero_transmit() {
    assert_eq!(rejected(&with(|p| p[40..48].fill(0))), Reject::ZeroTransmit);
}

#[test]
fn test_reject_sntp_wrong_origin() {
    assert_eq!(rejected(&with(|p| p[31] ^= 1)), Reject::WrongOrigin);
}

#[test]
fn test_reject_sntp_server_order() {
    let swapped = with(|p| {
        p[32..40].copy_from_slice(&ntp_stamp(T3_NS).to_be_bytes());
        p[40..48].copy_from_slice(&ntp_stamp(T2_NS).to_be_bytes());
    });
    assert_eq!(rejected(&swapped), Reject::ServerOrder);
}

#[test]
fn test_reject_sntp_root_dispersion() {
    assert_eq!(
        rejected(&with(|p| p[8..12].copy_from_slice(&0x0001_0000u32.to_be_bytes()))),
        Reject::RootDispersion
    );
    assert_eq!(
        rejected(&with(|p| p[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes()))),
        Reject::RootDelay
    );
}

#[test]
fn test_reject_sntp_negative_delay() {
    // The reply arrived before the server's own half second passed.
    assert_eq!(query().accept(SERVER, &reply(), T1_MONO + 400_000_000), Err(Reject::NegativeDelay));
    assert_eq!(query().accept(SERVER, &reply(), T1_MONO - 1), Err(Reject::NegativeDelay));
}

#[test]
fn test_reject_sntp_delay_over_bound() {
    let late = T1_MONO + 500_000_000 + 2_000_000_001;
    assert_eq!(query().accept(SERVER, &reply(), late), Err(Reject::DelayOverBound));
    assert!(query().accept(SERVER, &reply(), late - 1).is_ok(), "2 s exactly is still a sample");
}

#[test]
fn test_reject_sntp_unsolicited() {
    // A reply with no query outstanding never reaches a `Query`: the schedule names none.
    let mut schedule = time_sync::schedule::Schedule::new();
    assert_eq!(schedule.outstanding(), None);
    schedule.set(0, &[(time_sync::schedule::Source::Lease, SERVER)]);
    assert_eq!(schedule.outstanding(), None, "set sends nothing");
    assert_eq!(parse(&reply(), NONCE ^ 1), Err(Reject::WrongOrigin), "another query's reply");
}
