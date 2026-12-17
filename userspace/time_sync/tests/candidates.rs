// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The candidate order of RFC-0131: setting, lease, default; duplicates once; names only once
//! resolved. Addresses are synthetic.

use time_sync::candidates::Wants;
use time_sync::schedule::{Source, MAX_CANDIDATES};
use time_sync::server::{Host, DEFAULT_SERVER};
use time_sync::sntp::Endpoint;

const LEASE_A: [u8; 4] = [192, 168, 1, 1];
const LEASE_B: [u8; 4] = [192, 168, 1, 2];
const POOL: [u8; 4] = [10, 9, 8, 7];

fn endpoints(
    wants: &Wants<'_>,
    resolved: impl Fn(&str) -> Option<[u8; 4]>,
) -> Vec<(Source, Endpoint)> {
    let mut out = [(Source::Default, Endpoint { addr: [0; 4], port: 0 }); MAX_CANDIDATES];
    let n = wants.endpoints(resolved, &mut out);
    out[..n].to_vec()
}

fn pool(name: &str) -> Option<[u8; 4]> {
    (name == DEFAULT_SERVER).then_some(POOL)
}

#[test]
fn setting_then_lease_then_default() {
    let wants = Wants::new("10.0.2.2:12300", [LEASE_A, LEASE_B]);
    let sources: Vec<Source> = wants.iter().map(|w| w.source).collect();
    assert_eq!(sources, [Source::Settings, Source::Lease, Source::Lease, Source::Default]);
    assert_eq!(
        endpoints(&wants, pool),
        [
            (Source::Settings, Endpoint { addr: [10, 0, 2, 2], port: 12300 }),
            (Source::Lease, Endpoint { addr: LEASE_A, port: 123 }),
            (Source::Lease, Endpoint { addr: LEASE_B, port: 123 }),
            (Source::Default, Endpoint { addr: POOL, port: 123 }),
        ]
    );
}

#[test]
fn without_setting_or_lease_the_default_alone() {
    let wants = Wants::new("", [[0; 4]; 2]);
    assert_eq!(wants.names().collect::<Vec<_>>(), [DEFAULT_SERVER]);
    assert_eq!(endpoints(&wants, |_| None), [], "a name not resolved is no candidate");
    assert_eq!(endpoints(&wants, pool), [(Source::Default, Endpoint { addr: POOL, port: 123 })]);
}

#[test]
fn a_named_setting_is_resolved_like_the_default() {
    let wants = Wants::new("time.example.test", [LEASE_A, [0; 4]]);
    assert_eq!(wants.names().collect::<Vec<_>>(), ["time.example.test", DEFAULT_SERVER]);
    let first = wants.iter().next().map(|w| w.host);
    assert_eq!(first, Some(Host::Name("time.example.test")));
    // Only the lease's address while the names are out.
    assert_eq!(
        endpoints(&wants, |_| None),
        [(Source::Lease, Endpoint { addr: LEASE_A, port: 123 })]
    );
}

#[test]
fn the_same_server_twice_is_asked_once_at_its_first_place() {
    let wants = Wants::new("192.168.1.1", [LEASE_A, LEASE_A]);
    let sources: Vec<Source> = wants.iter().map(|w| w.source).collect();
    assert_eq!(sources, [Source::Settings, Source::Default]);
    // A name resolving to an address already listed adds nothing.
    let to_lease = |_: &str| Some(LEASE_A);
    assert_eq!(
        endpoints(&wants, to_lease),
        [(Source::Settings, Endpoint { addr: LEASE_A, port: 123 })]
    );
}

#[test]
fn test_reject_time_server_setting_never_stored_names_nothing() {
    // settingsd refuses these; were one read anyway, it is no candidate.
    for bad in ["10.0.2.2:0", "-bad.test", "1.2.3"] {
        let wants = Wants::new(bad, [[0; 4]; 2]);
        assert!(wants.iter().all(|w| w.source != Source::Settings), "{bad}");
    }
}
