// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: 802.11 headers and management frames: what the station builds is read back whole, and
//! what is shorter than its own bits say is refused.

use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::frame::{
    association_request, authentication_request, deauthentication, probe_request, query, reason,
    Action, AssociationResponse, Authentication, Beacon, Header, Kind, Subtype,
};
use nexus_wlan::ie::{find, id};
use proptest::prelude::*;

const STATION: Addr = Addr([2, 0, 0, 0, 0, 0x51]);
const NETWORK: Addr = Addr([2, 0, 0, 0, 0, 0xa1]);
const RATES: &[u8] = &[0x82, 0x84, 0x8b, 0x96, 12, 18, 24, 36, 48, 72, 96, 108];

#[test]
fn an_association_request_carries_what_was_chosen() {
    let name = Name::new(b"test-net").unwrap();
    let frame = association_request(STATION, NETWORK, 0x0411, &name, RATES, &[48, 2, 1, 0]);
    let header = Header::parse(&frame).unwrap();
    assert_eq!((header.kind, header.management()), (Kind::Management, Subtype::AssociationRequest));
    assert_eq!((header.receiver, header.transmitter, header.third), (NETWORK, STATION, NETWORK));
    let body = &frame[header.len..];
    assert_eq!(&body[..4], [0x11, 0x04, 10, 0]);
    assert_eq!(find(&body[4..], id::NAME, 0..=32).unwrap().data, b"test-net");
    assert_eq!(find(&body[4..], id::RATES, 1..=8).unwrap().data, &RATES[..8]);
    assert_eq!(find(&body[4..], id::MORE_RATES, 1..=8).unwrap().data, &RATES[8..]);
    assert_eq!(find(&body[4..], id::RSN, 2..=2).unwrap().data, [1, 0]);
}

#[test]
fn the_other_management_frames_are_read_back() {
    let frame = authentication_request(STATION, NETWORK);
    let header = Header::parse(&frame).unwrap();
    assert_eq!(header.management(), Subtype::Authentication);
    let auth = Authentication::parse(&frame[header.len..]).unwrap();
    assert_eq!((auth.algorithm, auth.step, auth.status), (0, 1, 0));

    let frame = deauthentication(STATION, NETWORK, 3);
    assert_eq!(Header::parse(&frame).unwrap().management(), Subtype::Deauthentication);
    assert_eq!(reason(&frame[24..]), Some(3));
    assert_eq!(reason(&frame[24..25]), None);

    let frame = probe_request(Addr::BROADCAST, STATION, b"", &RATES[..4]);
    let header = Header::parse(&frame).unwrap();
    assert_eq!(header.management(), Subtype::ProbeRequest);
    assert!(header.receiver.is_group());
    assert_eq!(find(&frame[24..], id::NAME, 0..=32).unwrap().data, b"");
    assert!(find(&frame[24..], id::MORE_RATES, 0..=8).is_none());

    let frame = query(STATION, NETWORK, true, 0x1234);
    assert_eq!(Header::parse(&frame).unwrap().management(), Subtype::Action);
    assert_eq!(Action::parse(&frame[24..]), Some(Action::QueryResponse(0x1234)));
    let frame = query(STATION, NETWORK, false, 7);
    assert_eq!(Action::parse(&frame[24..]), Some(Action::QueryRequest(7)));
}

#[test]
fn a_data_header_grows_with_its_bits() {
    let mut frame = vec![0u8; 40];
    frame[0] = 0x08;
    frame[22] = 0x35;
    frame[23] = 0x12;
    let plain = Header::parse(&frame).unwrap();
    assert_eq!((plain.kind, plain.len, plain.tid), (Kind::Data, 24, None));
    assert_eq!((plain.sequence, plain.fragment), (0x123, 5));

    frame[0] = 0x88;
    frame[1] = 0x02 | 0x40 | 0x08 | 0x04;
    frame[24] = 0x85;
    let quality = Header::parse(&frame).unwrap();
    assert_eq!((quality.len, quality.tid, quality.aggregate), (26, Some(5), true));
    assert!(quality.from_ds && !quality.to_ds && quality.protected && quality.retry);
    assert!(quality.more_fragments);

    frame[1] = 0x03 | 0x80;
    assert_eq!(Header::parse(&frame).unwrap().len, 24 + 6 + 2 + 4);
    assert!(Header::parse(&frame[..35]).is_none(), "shorter than its bits say");
}

#[test]
fn test_reject_frame_that_is_cut_or_no_management_or_data_frame() {
    let frame = authentication_request(STATION, NETWORK);
    assert!(Header::parse(&frame[..23]).is_none());
    let mut other = frame.clone();
    other[0] |= 0x04;
    assert!(Header::parse(&other).is_none(), "a control frame");
    other[0] = frame[0] | 0x01;
    assert!(Header::parse(&other).is_none(), "another version");
    assert!(Beacon::parse(&[0; 11]).is_none());
    assert!(Authentication::parse(&[0; 5]).is_none());
    assert!(AssociationResponse::parse(&[0; 5]).is_none());
    assert!(Action::parse(&[8]).is_none());
    assert!(Action::parse(&[8, 1, 0]).is_none(), "a transaction number cut in half");
    assert_eq!(Action::parse(&[8, 2, 0, 0]), Some(Action::Other));
}

#[test]
fn a_beacon_and_an_association_response_are_read() {
    let mut body = vec![0u8; 12];
    body[8] = 100;
    body[10] = 0x11;
    body.extend_from_slice(&[0, 1, b'n']);
    let beacon = Beacon::parse(&body).unwrap();
    assert_eq!((beacon.interval, beacon.capability & Beacon::PRIVACY), (100, 0x10));
    assert_eq!(beacon.elements, [0, 1, b'n']);

    let response = AssociationResponse::parse(&[0x11, 0, 0, 0, 0x05, 0xc0, 1, 0]).unwrap();
    assert_eq!((response.status, response.number), (0, 5), "the two top bits are not the number");
    assert_eq!(response.elements, [1, 0]);
}

proptest! {
    #[test]
    fn a_header_never_reaches_beyond_its_frame(
        frame in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        if let Some(header) = Header::parse(&frame) {
            prop_assert!(header.len <= frame.len());
            let body = &frame[header.len..];
            let _ = (Beacon::parse(body), Authentication::parse(body), Action::parse(body));
            let _ = (AssociationResponse::parse(body), reason(body));
        }
    }
}
