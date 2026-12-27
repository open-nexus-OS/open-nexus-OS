// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! `RESOLVE` through the engine (RFC-0105 §2, TASK-0138 P2): the lease names the name server,
//! the scripted wire plays it — `example.org` has an A record, `nx.example.org` does not exist,
//! `silent.example.org` is never answered. Proves: the answer, the failed name, the give-up by
//! the engine's ONE deadline alone (the clock only jumps to it), no server → refused, the query
//! table's bound, and that a cancelled query ends in no event and frees its slot.

use nexus_net_os::dhcp::AddrProfile;
use nexus_net_os::dns::{ResolveDone, ResolveError, MAX_QUERIES};
use nexus_net_os::engine::{EngineEvent, NicId};
use nexus_net_os::scripted::ANSWER;

use super::net::*;

/// Engine A leased from the scripted server, which also serves names.
fn leased() -> Net {
    let mut net = Net::new(AddrProfile::Dhcp, stat(B_IP));
    net.dhcp = true;
    net.name_server = true;
    net.run(5_000, |n| n.a.addr(NicId::FIRST).is_some());
    assert_eq!(
        net.a.addr(NicId::FIRST).map(|s| s.dns[0]),
        Some(SERVER),
        "the lease names the server"
    );
    net
}

fn resolved(net: &Net) -> Vec<ResolveDone> {
    net.events[0]
        .iter()
        .filter_map(|e| if let EngineEvent::Resolved(r) = e { Some(*r) } else { None })
        .collect()
}

fn run_until_resolved(net: &mut Net, n: usize) {
    net.run(20_000, |net| resolved(net).len() >= n);
}

#[test]
fn a_name_resolves_through_the_lease_name_server() {
    let mut net = leased();
    net.a.resolve("example.org", 5, net.now).expect("resolve");
    run_until_resolved(&mut net, 1);
    assert_eq!(resolved(&net), [ResolveDone { tag: 5, addr: Some(ANSWER) }]);
}

#[test]
fn no_such_name_ends_in_one_failed_result() {
    let mut net = leased();
    net.a.resolve("nx.example.org", 6, net.now).expect("resolve");
    run_until_resolved(&mut net, 1);
    assert_eq!(resolved(&net), [ResolveDone { tag: 6, addr: None }]);
}

/// Nobody answers: the library retransmits and gives up inside the engine's one deadline — the
/// harness only ever jumps the clock to it, and a stack without a deadline fails the run.
#[test]
fn silence_gives_up_by_the_deadline_alone() {
    let mut net = leased();
    let start = net.now;
    net.a.resolve("silent.example.org", 7, net.now).expect("resolve");
    run_until_resolved(&mut net, 1);
    assert_eq!(resolved(&net), [ResolveDone { tag: 7, addr: None }]);
    assert!(net.now - start >= 10_000_000_000, "given up at the library's timeout, not earlier");
}

#[test]
fn test_reject_resolve_without_name_server() {
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    assert_eq!(net.a.resolve("example.org", 1, net.now), Err(ResolveError::NoServer));
    // Before a lease is there, too.
    let mut net = Net::new(AddrProfile::Dhcp, stat(B_IP));
    assert_eq!(net.a.resolve("example.org", 1, net.now), Err(ResolveError::NoServer));
}

#[test]
fn test_reject_resolve_table_full() {
    let mut net = leased();
    for tag in 0..MAX_QUERIES as u32 {
        net.a.resolve("silent.example.org", tag, net.now).expect("within the table");
    }
    assert_eq!(net.a.resolve("example.org", 99, net.now), Err(ResolveError::Busy));
    // A cancelled query ends in no event and frees its slot.
    assert!(net.a.resolve_cancel(3));
    assert!(!net.a.resolve_cancel(3), "cancelled once");
    net.a.resolve("example.org", 99, net.now).expect("the freed slot");
    run_until_resolved(&mut net, MAX_QUERIES);
    let done = resolved(&net);
    assert!(done.iter().all(|r| r.tag != 3), "{done:?}");
    assert!(done.contains(&ResolveDone { tag: 99, addr: Some(ANSWER) }));
}
