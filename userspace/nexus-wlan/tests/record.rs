// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the state record's bytes (RFC-0136, version 1), and a reader that trusts none of them.

use nexus_wlan::addr::Name;
use nexus_wlan::app::{self, Heard, Request, FRAME_MAX};
use nexus_wlan::record::{Failure, Radio, Record, Seen, State, RECORD_MAX, SEEN_MAX};
use nexus_wlan::regulatory::Band;
use nexus_wlan::scan::Security;
use proptest::prelude::*;

fn seen(name: &str, signal: i8, security: Security) -> Seen {
    let name = Name::new(name.as_bytes()).unwrap();
    Seen { name, signal, security, known: false, joined: false, auto: false, five: false }
}

fn joined() -> Record {
    Record {
        radio: Radio::On,
        state: State::Joined,
        error: Failure::None,
        band: Some(Band::Five),
        signal: -47,
        joined: Some(0),
        generation: 0x0102_0304,
        networks: vec![
            Seen {
                known: true,
                joined: true,
                auto: true,
                five: true,
                ..seen("ab", -47, Security::Passphrase)
            },
            seen("open", -80, Security::Open),
        ],
    }
}

fn encoded(record: &Record) -> Vec<u8> {
    let mut bytes = Vec::new();
    record.encode(&mut bytes);
    bytes
}

#[test]
fn the_bytes_are_the_contracts() {
    let bytes = encoded(&joined());
    assert_eq!(bytes[..11], [2, 3, 0, 2, 0xd1, 0, 2, 4, 3, 2, 1]);
    assert_eq!(bytes[11..14], [2, b'a', b'b']);
    assert_eq!(bytes[14..44], [0; 30]);
    assert_eq!(bytes[44..47], [0xd1, 2, 0x0f]);
    assert_eq!(bytes[47 + 33..], [0xb0, 1, 0]);
    assert_eq!(Record::decode(&bytes), Some(joined()));
    assert_eq!(encoded(&Record::default()), [0, 0, 0, 0, 0, 0xff, 0, 0, 0, 0, 0]);
}

#[test]
fn a_full_record_stays_within_its_bound() {
    let networks = vec![seen(&"n".repeat(32), -60, Security::Sae); SEEN_MAX + 5];
    let record = Record { networks, ..Record::default() };
    let bytes = encoded(&record);
    assert_eq!(bytes.len(), RECORD_MAX);
    assert_eq!(Record::decode(&bytes).unwrap().networks.len(), SEEN_MAX);
}

#[test]
fn test_reject_record_with_values_nobody_wrote() {
    let good = encoded(&joined());
    // Radio, state, error, band, joined beyond the list, more networks than follow, a name longer
    // than its field, an unknown security, an unknown flag.
    let wrong =
        [(0, 3), (1, 5), (2, 7), (3, 3), (5, 2), (6, 3), (6, 1), (11, 33), (45, 4), (46, 16)];
    for (at, value) in wrong {
        let mut bytes = good.clone();
        bytes[at] = value;
        assert_eq!(Record::decode(&bytes), None, "byte {at} = {value}");
    }
    for cut in 0..good.len() {
        assert_eq!(Record::decode(&good[..cut]), None);
    }
    assert_eq!(Record::decode(&[&good[..], &[0]].concat()), None);
}

#[test]
fn the_frames_between_an_app_and_the_driver() {
    assert_eq!(Request::Watch.encode(), *b"WL\x01\x01");
    for request in [Request::Watch, Request::State, Request::Scan] {
        assert_eq!(Request::decode(&request.encode()), Some(request));
    }
    assert_eq!(app::moved(), *b"WL\x01\x40");
    assert_eq!(Heard::decode(&app::moved()), Some(Heard::Moved));
    let state = app::state(&joined());
    assert_eq!(state[..5], *b"WL\x01\x82\x00");
    assert_eq!(Heard::decode(&state), Some(Heard::State(joined())));
    for taken in [true, false] {
        assert_eq!(Heard::decode(&app::scan(taken)), Some(Heard::Scan(taken)));
    }
    let networks = vec![seen(&"n".repeat(32), -60, Security::Sae); SEEN_MAX];
    assert_eq!(app::state(&Record { networks, ..Record::default() }).len(), FRAME_MAX);
}

#[test]
fn test_reject_frames_that_are_none_of_the_wire() {
    for frame in
        [&b""[..], b"WL\x01", b"WL\x02\x01", b"WM\x01\x01", b"WL\x01\x04", b"WL\x01\x01\x00"]
    {
        assert_eq!(Request::decode(frame), None);
    }
    let mut state = app::state(&joined());
    state.push(0);
    assert_eq!(Heard::decode(&state), None);
    for frame in [&b"WL\x01\x82"[..], b"WL\x01\x82\x01", b"WL\x01\x83\x02", b"WL\x01\x83\x00\x00"] {
        assert_eq!(Heard::decode(frame), None);
    }
}

proptest! {
    #[test]
    fn any_bytes_are_survived(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        if let Some(record) = Record::decode(&bytes) {
            prop_assert_eq!(Record::decode(&encoded(&record)), Some(record));
        }
    }
}
