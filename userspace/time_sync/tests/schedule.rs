// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The schedule of RFC-0131 over fixed and generated event sequences: the cadence after an
//! accepted sample, the rotation and backoff of a silent server, the kisses, and the bounds that
//! hold under any sequence — never two queries to one server within 15 s, no interval beyond
//! 1024 s, no deadline without a candidate.

use time_sync::schedule::{
    Due, Schedule, Source, FIRST_INTERVAL_NS, MAX_INTERVAL_NS, MIN_GAP_NS, REPLY_DEADLINE_NS,
};
use time_sync::sntp::{Endpoint, Kiss};

const S: u64 = 1_000_000_000;
const A: Endpoint = Endpoint { addr: [10, 0, 2, 2], port: 12300 };
const B: Endpoint = Endpoint { addr: [192, 168, 1, 1], port: 123 };

fn query(s: &mut Schedule, now: u64) -> Endpoint {
    match s.due(now) {
        Due::Query { to, .. } => to,
        other => panic!("expected a query at {now}, got {other:?}"),
    }
}

#[test]
fn no_candidate_no_deadline() {
    let mut s = Schedule::new();
    assert_eq!(s.deadline(), None);
    assert_eq!(s.due(10 * S), Due::Wait);
    s.set(0, &[]);
    assert_eq!(s.deadline(), None);
}

#[test]
fn an_answering_server_is_asked_at_16_64_256_then_every_1024_s() {
    let mut s = Schedule::new();
    s.set(0, &[(Source::Lease, A), (Source::Default, B)]);
    let mut now = 0;
    assert_eq!(query(&mut s, now), A);
    assert_eq!(s.deadline(), Some(REPLY_DEADLINE_NS));
    now += S / 10;
    s.accepted(now);
    for step in [16, 64, 256, 1024, 1024] {
        assert_eq!(s.deadline(), Some(now + step * S));
        assert_eq!(s.due(now + step * S - 1), Due::Wait);
        now += step * S;
        assert_eq!(query(&mut s, now), A, "the answering server stays the one asked");
        s.accepted(now);
    }
}

#[test]
fn a_silent_server_is_rotated_and_backs_off_to_1024_s() {
    let mut s = Schedule::new();
    s.set(0, &[(Source::Settings, A)]);
    let mut now = 0;
    let mut gaps = Vec::new();
    let mut last = None;
    for _ in 0..10 {
        let at = s.deadline().expect("a deadline");
        now = now.max(at);
        assert_eq!(query(&mut s, now), A);
        if let Some(prev) = last {
            gaps.push((now - prev) / S);
        }
        last = Some(now);
        now += REPLY_DEADLINE_NS;
        assert_eq!(s.due(now), Due::Expired);
        s.expired(now);
    }
    assert_eq!(gaps[..7], [18, 34, 66, 130, 258, 514, 1026]);
    assert!(gaps.iter().all(|g| *g <= MAX_INTERVAL_NS / S + 2));
}

#[test]
fn a_silent_server_hands_over_to_the_next_candidate() {
    let mut s = Schedule::new();
    s.set(0, &[(Source::Settings, A), (Source::Lease, B)]);
    assert_eq!(query(&mut s, 0), A);
    s.expired(REPLY_DEADLINE_NS);
    assert_eq!(query(&mut s, REPLY_DEADLINE_NS), B, "the next candidate at once");
}

#[test]
fn a_deny_kiss_drops_the_server_until_the_candidates_are_set_again() {
    let mut s = Schedule::new();
    s.set(0, &[(Source::Default, A)]);
    assert_eq!(query(&mut s, 0), A);
    s.kissed(S, Kiss::Deny);
    assert_eq!(s.deadline(), None, "no usable candidate");
    s.set(2 * S, &[(Source::Default, A)]);
    assert_eq!(s.due(2 * S), Due::Wait, "back, but not within 15 s of its query");
    assert_eq!(query(&mut s, MIN_GAP_NS), A);
}

#[test]
fn a_rate_kiss_doubles_that_servers_interval() {
    let mut s = Schedule::new();
    s.set(0, &[(Source::Lease, A)]);
    assert_eq!(query(&mut s, 0), A);
    s.kissed(S, Kiss::Rate);
    // Backoff 16 s doubled once by the kiss → 32 s from the kiss.
    assert_eq!(s.deadline(), Some(S + 2 * FIRST_INTERVAL_NS));
}

#[test]
fn a_new_list_keeps_the_gap_and_the_query_that_is_out() {
    let mut s = Schedule::new();
    s.set(0, &[(Source::Lease, A)]);
    assert_eq!(query(&mut s, 0), A);
    // A name resolved one second later: the list grows, the query to A stays out.
    s.set(S, &[(Source::Settings, B), (Source::Lease, A)]);
    assert_eq!(s.deadline(), Some(REPLY_DEADLINE_NS), "the reply deadline of the query to A");
    s.accepted(S + S / 2);
    // A list without A, then with A again: A is not asked within 15 s of its query.
    s.set(2 * S, &[(Source::Default, B)]);
    s.set(3 * S, &[(Source::Lease, A)]);
    assert_eq!(s.deadline(), Some(MIN_GAP_NS), "15 s after the query at 0");
}

#[test]
fn a_full_memory_holds_the_next_query_until_its_oldest_ages_out() {
    let server = |n: u8| Endpoint { addr: [192, 168, 1, n], port: 123 };
    let mut s = Schedule::new();
    // Eight servers, each refusing at once (a kiss), over two lists of four: eight queries in
    // eight milliseconds.
    let mut now = 0;
    for list in [[1u8, 2, 3, 4], [5, 6, 7, 8]] {
        let list = list.map(|n| (Source::Lease, server(n)));
        s.set(now, &list);
        for _ in 0..4 {
            query(&mut s, now);
            now += 1_000_000;
            s.kissed(now, Kiss::Deny);
        }
    }
    // A ninth server waits until the first query is 15 s old.
    s.set(now, &[(Source::Default, server(9))]);
    assert_eq!(s.deadline(), Some(MIN_GAP_NS));
    assert_eq!(s.due(MIN_GAP_NS - 1), Due::Wait);
    assert_eq!(query(&mut s, MIN_GAP_NS), server(9));
}

/// A small deterministic generator (no external crate).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn under_any_sequence_no_two_queries_to_one_server_within_15_s() {
    for seed in 1..200u64 {
        let mut rng = Lcg(seed);
        let mut s = Schedule::new();
        let lists: [&[(Source, Endpoint)]; 3] = [
            &[(Source::Settings, A), (Source::Lease, B)],
            &[(Source::Lease, B)],
            &[(Source::Default, A), (Source::Lease, B)],
        ];
        s.set(0, lists[0]);
        let mut now = 0u64;
        let mut last: [Option<u64>; 2] = [None, None];
        for _ in 0..300 {
            now += rng.next() % (40 * S);
            match s.due(now) {
                Due::Query { to, .. } => {
                    let i = usize::from(to == B);
                    if let Some(prev) = last[i] {
                        assert!(now - prev >= MIN_GAP_NS, "seed {seed}: {}s", (now - prev) / S);
                    }
                    last[i] = Some(now);
                    match rng.next() % 5 {
                        0 => s.accepted(now + S / 10),
                        1 => s.kissed(now + S / 10, Kiss::Rate),
                        2 => s.kissed(now + S / 10, Kiss::Other),
                        _ => {}
                    }
                }
                Due::Expired => s.expired(now),
                Due::Wait => {}
            }
            // Now and then a new list (a name resolved, the lease renewed).
            if rng.next() % 7 == 0 {
                s.set(now, lists[(rng.next() % 3) as usize]);
            }
            if let Some(at) = s.deadline() {
                assert!(
                    at <= now + MAX_INTERVAL_NS + MIN_GAP_NS,
                    "seed {seed}: deadline beyond bound"
                );
            }
        }
    }
}
