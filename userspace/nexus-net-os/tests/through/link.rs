// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The address unit as its caller steers it (RFC-0105 §2 "the interface and its
//! configuration", "Timers"): park and resume, who owns a held lease's expiry, and the
//! acknowledged lease's times read bounded from the packet the library accepted. The role
//! that decides WHEN is netstackd's (`tests/contract/link.rs` there); here the test plays it.

use nexus_net_os::dhcp::lease::{self, Acked, OptionError};
use nexus_net_os::dhcp::AddrProfile;
use nexus_net_os::engine::NicId;
use nexus_net_os::scripted::DhcpScript;

use super::net::*;

const SEC: u64 = 1_000_000_000;

/// A DHCP message of the fixed part, the cookie and `options`.
fn packet(options: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 240];
    p[16..20].copy_from_slice(&LEASED);
    p[236..240].copy_from_slice(&[99, 130, 83, 99]);
    p.extend_from_slice(options);
    p
}

#[test]
fn test_reject_dhcp_option_overruns_packet() {
    // Option 51 says four bytes; the packet ends after two.
    assert_eq!(lease::parse(&packet(&[53, 1, 5, 51, 4, 0, 0])), Err(OptionError::Overrun));
    // An option kind as the packet's last byte: no length to read.
    assert_eq!(lease::parse(&packet(&[53, 1, 5, 51])), Err(OptionError::Overrun));
    // A length that runs past an END further on is still an overrun, never a read beyond.
    assert_eq!(lease::parse(&packet(&[54, 200, 10, 0, 0, 254, 255])), Err(OptionError::Overrun));
}

#[test]
fn test_reject_dhcp_options_that_are_not_a_lease() {
    assert_eq!(lease::parse(&[0u8; 239]), Err(OptionError::Short));
    assert_eq!(lease::parse(&[0u8; 300]), Err(OptionError::NoCookie));
    // No END: what follows in the library's buffer is an older packet's.
    assert_eq!(lease::parse(&packet(&[53, 1, 5, 51, 4, 0, 0, 2, 88])), Err(OptionError::NoEnd));
    assert_eq!(lease::parse(&packet(&[0, 0, 0])), Err(OptionError::NoEnd));
    // A time of two bytes, a message type of two.
    assert_eq!(lease::parse(&packet(&[51, 2, 2, 88, 255])), Err(OptionError::Length(51)));
    assert_eq!(lease::parse(&packet(&[53, 2, 5, 5, 255])), Err(OptionError::Length(53)));
}

#[test]
fn the_lease_options_are_read_up_to_the_end_option() {
    let options = [
        0, 53, 1, 5, 1, 4, 255, 255, 255, 0, 51, 4, 0, 0, 2, 88, 58, 4, 0, 0, 0, 100, 59, 4, 0, 0,
        1, 244, 54, 4, 10, 0, 0, 254, 255, 51, 4, 9, 9, 9, 9,
    ];
    let want = Acked {
        message_type: lease::ACK,
        your_ip: LEASED,
        lease_s: Some(600),
        t1_s: Some(100),
        t2_s: Some(500),
        server: Some(SERVER),
        ntp: [[0; 4]; 2],
    };
    assert_eq!(lease::parse(&packet(&options)), Ok(want), "nothing behind END counts");
}

#[test]
fn the_lease_names_its_time_servers() {
    let two =
        lease::parse(&packet(&[53, 1, 5, 42, 12, 10, 0, 2, 2, 10, 0, 2, 3, 10, 0, 2, 4, 255]));
    assert_eq!(two.map(|a| a.ntp), Ok([[10, 0, 2, 2], [10, 0, 2, 3]]), "the first two count");
    let one = lease::parse(&packet(&[42, 4, 10, 0, 2, 2, 42, 4, 9, 9, 9, 9, 255]));
    assert_eq!(one.map(|a| a.ntp), Ok([[10, 0, 2, 2], [0; 4]]), "the first option counts");
}

#[test]
fn test_reject_dhcp_time_server_list_malformed() {
    // A list of no multiple of four or of none names no server, and keeps the lease's times.
    for options in
        [&[42, 3, 10, 0, 2, 51, 4, 0, 0, 2, 88, 255][..], &[42, 0, 51, 4, 0, 0, 2, 88, 255]]
    {
        let acked = lease::parse(&packet(options));
        assert_eq!(acked.map(|a| (a.ntp, a.lease_s)), Ok(([[0; 4]; 2], Some(600))));
    }
    // Its length running past the packet is still an overrun.
    assert_eq!(lease::parse(&packet(&[42, 8, 10, 0, 2, 2])), Err(OptionError::Overrun));
}

fn leased(script: DhcpScript) -> Net {
    let mut net = Net::new(AddrProfile::Dhcp, stat(B_IP));
    net.dhcp = true;
    net.script = Some(script);
    net.run(5_000, |n| n.a.addr(NicId::FIRST).is_some());
    net
}

#[test]
fn the_acknowledged_lease_times_reach_the_caller() {
    let script = DhcpScript {
        lease_s: Some(600),
        t1_s: Some(100),
        t2_s: Some(500),
        ..DhcpScript::home(false)
    };
    let net = leased(script);
    let lease = net.a.lease(NicId::FIRST).expect("the unit possesses the lease it obtained");
    assert_eq!((lease.lease_s, lease.t1_s, lease.t2_s), (Some(600), Some(100), Some(500)));
    assert_eq!((lease.state.addr, lease.server), (LEASED, SERVER));
    assert!(lease.expires_ns >= 600 * SEC && lease.expires_ns <= net.now + 600 * SEC);
    // A server that names no lease time: the library's default, mirrored.
    let net = leased(DhcpScript { lease_s: None, ..DhcpScript::home(false) });
    let lease = net.a.lease(NicId::FIRST).expect("lease");
    assert_eq!(lease.lease_s, None);
    assert!(lease.expires_ns >= 120 * SEC && lease.expires_ns <= net.now + 120 * SEC);
}

/// When each DISCOVER leaves, on a wire where nobody answers: the turns come only when the
/// engine's own deadline says so.
fn asks_at(net: &mut Net, until: u64) -> Vec<u64> {
    let mut at = Vec::new();
    while net.now <= until {
        let now = net.now;
        let _ = net.a.turn(now, &mut |_, _| true, &mut |_| ());
        at.extend(net.da.sent().iter().map(|_| now));
        net.now = net.a.next_deadline_ns().expect("the unit asks again").max(now + 1);
    }
    at
}

/// The first request after a join can get lost on its way (measured on the board): the second
/// one leaves after a second and this device's own part of the next quarter, each further one
/// after twice the time, at most ten seconds apart.
#[test]
fn a_request_nobody_answers_is_repeated_soon_and_then_ever_more_rarely() {
    let gaps = |at: &[u64]| at.windows(2).map(|two| two[1] - two[0]).collect::<Vec<_>>();
    let mut net = Net::new(AddrProfile::Dhcp, stat(B_IP));
    let first = asks_at(&mut net, 40 * SEC);
    let own = first[1];
    assert!((SEC..=SEC + 255_000_000).contains(&own), "{own}");
    assert_eq!(gaps(&first)[..4], [own, own, 2 * own, 4 * own]);
    assert!(gaps(&first)[4..].iter().all(|gap| (8 * SEC..=10 * SEC).contains(gap)), "{first:?}");
    // The link comes up again: it starts with the short gaps, and with the same ones.
    let up = net.now;
    assert!(net.a.dhcp_park(NicId::FIRST) && net.a.dhcp_resume(NicId::FIRST, up));
    let again = asks_at(&mut net, up + 5 * SEC);
    assert_eq!(again.iter().map(|t| t - up).collect::<Vec<_>>(), first[..again.len()]);
}

/// A lost first request costs a second, not ten.
#[test]
fn a_lost_first_request_costs_a_second() {
    let mut net = Net::new(AddrProfile::Dhcp, stat(B_IP));
    let _ = net.a.turn(0, &mut |_, _| true, &mut |_| ());
    assert_eq!(net.da.sent().len(), 1, "sent, and lost");
    net.dhcp = true;
    net.script = Some(DhcpScript::home(false));
    net.run(5_000, |n| n.a.addr(NicId::FIRST).is_some());
    assert!(net.now < 1_300_000_000, "leased after {} ms", net.now / 1_000_000);
}

#[test]
fn a_parked_unit_sends_nothing_and_waits_for_nothing() {
    // Nobody answers on this wire: the running unit retries DISCOVER by its deadline.
    let mut net = Net::new(AddrProfile::Dhcp, stat(B_IP));
    net.step();
    assert!(net.a.dhcp_running(NicId::FIRST) && net.a.next_deadline_ns().is_some());
    assert!(net.a.dhcp_park(NicId::FIRST));
    assert!(!net.a.dhcp_park(NicId::FIRST), "parked once");
    for _ in 0..3 {
        net.step();
    }
    assert_eq!(net.a.next_deadline_ns(), None, "a parked unit contributes no deadline");
    assert!(net.da.sent().is_empty(), "and no frame");
    // Resumed, it asks at once.
    let now = net.now;
    assert!(net.a.dhcp_resume(NicId::FIRST, now));
    let [ea, _] = &mut net.events;
    let _ = net.a.turn(now, &mut |_, _| true, &mut |e| ea.push(e));
    assert_eq!(net.da.sent().len(), 1, "the DISCOVER leaves with the next turn");
    let runs = net.a.dhcp_runs(NicId::FIRST);
    assert_eq!((runs.resumes, runs.parks), (2, 1));
}

#[test]
fn test_reject_expiry_by_the_caller_while_the_unit_possesses_the_lease() {
    let mut net = leased(DhcpScript::home(false));
    // The library holds the timers: the caller's expiry does nothing.
    assert_eq!(net.a.addr_expire(NicId::FIRST), None);
    assert_eq!(net.a.addr(NicId::FIRST).map(|s| s.addr), Some(LEASED));
    // Parked: the address stays applied, the lease is the caller's to end.
    assert!(net.a.dhcp_park(NicId::FIRST));
    assert_eq!(net.a.lease(NicId::FIRST), None);
    assert_eq!(
        net.a.addr(NicId::FIRST).map(|s| s.addr),
        Some(LEASED),
        "a park never removes the address"
    );
    assert_eq!(net.a.addr_expire(NicId::FIRST).map(|s| s.addr), Some(LEASED));
    assert_eq!(net.a.addr(NicId::FIRST), None);
    assert_eq!(net.a.addr_expire(NicId::FIRST), None, "once");
    // The declared address of the other side is nobody's lease.
    assert_eq!(net.b.addr_expire(NicId::FIRST), None);
    assert!(net.b.addr(NicId::FIRST).is_some());
}
