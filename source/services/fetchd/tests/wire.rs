// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! fetchd wire v1 (RFC-0129): the codec round trips, refuses every frame that is not exactly
//! its own, and names every refusal as the libraries do.

use fetch::{FetchError, NetError, Reject};
use fetchd::wire::{
    decode_get, encode_get, reason, status, Get, Reply, GET_HEAD_LEN, INLINE_BODY_MAX,
    REPLY_HEAD_LEN, URL_MAX,
};
use nexus_net::wire::WireAddr;

const VIA: WireAddr = WireAddr { ip: [192, 0, 2, 7], port: 8443 };

#[test]
fn a_get_round_trips_with_and_without_via() {
    let frame = encode_get(7, Some(VIA), "https://ec.lab.test/").expect("frame");
    assert_eq!(frame.len(), GET_HEAD_LEN + 20);
    assert_eq!(
        decode_get(&frame),
        Ok(Get { nonce: 7, via: Some(VIA), url: "https://ec.lab.test/" })
    );
    let frame = encode_get(8, None, "https://ec.lab.test/a").expect("frame");
    assert_eq!(decode_get(&frame), Ok(Get { nonce: 8, via: None, url: "https://ec.lab.test/a" }));
}

#[test]
fn test_reject_get_frame_that_is_not_exactly_a_get() {
    let good = encode_get(0x0102_0304, Some(VIA), "https://ec.lab.test/").expect("frame");
    // Too short to carry a nonce: refused with nonce 0.
    assert_eq!(decode_get(&good[..7]), Err(0));
    assert_eq!(decode_get(&[]), Err(0));
    // Every later defect echoes the nonce.
    assert_eq!(decode_get(&good[..GET_HEAD_LEN - 1]), Err(0x0102_0304));
    for (at, value) in [(2, 2u8), (3, 9)] {
        let mut bad = good.clone();
        bad[at] = value;
        assert_eq!(decode_get(&bad), Err(0x0102_0304), "byte {at}");
    }
    let mut other_family = good.clone();
    other_family[0] = b'T';
    assert_eq!(decode_get(&other_family), Err(0), "another family's frame names no nonce");
    // The length must be exactly head + url_len.
    let mut long = good.clone();
    long.push(b'x');
    assert_eq!(decode_get(&long), Err(0x0102_0304));
    assert_eq!(decode_get(&good[..good.len() - 1]), Err(0x0102_0304));
    // An address without a port, a port without an address.
    let mut no_port = good.clone();
    no_port[12..14].copy_from_slice(&[0, 0]);
    assert_eq!(decode_get(&no_port), Err(0x0102_0304));
    let mut no_ip = good.clone();
    no_ip[8..12].copy_from_slice(&[0; 4]);
    assert_eq!(decode_get(&no_ip), Err(0x0102_0304));
    // Bytes that are not UTF-8.
    let mut not_text = good.clone();
    let last = not_text.len() - 1;
    not_text[last] = 0xff;
    assert_eq!(decode_get(&not_text), Err(0x0102_0304));
}

#[test]
fn test_reject_get_url_above_its_bound_or_empty() {
    assert_eq!(encode_get(1, None, ""), None);
    assert_eq!(encode_get(1, None, &"a".repeat(URL_MAX + 1)), None);
    assert!(encode_get(1, None, &"a".repeat(URL_MAX)).is_some());
    // Hand-built: a frame whose url_len is above the bound, and one that names none.
    let mut frame = encode_get(1, None, &"a".repeat(URL_MAX)).expect("frame");
    frame.push(b'a');
    frame[14..16].copy_from_slice(&((URL_MAX + 1) as u16).to_le_bytes());
    assert_eq!(decode_get(&frame), Err(1));
    let mut empty = encode_get(1, None, "a").expect("frame");
    empty.truncate(GET_HEAD_LEN);
    empty[14..16].copy_from_slice(&[0, 0]);
    assert_eq!(decode_get(&empty), Err(1));
}

#[test]
fn a_reply_round_trips_and_fits_one_frame() {
    let reply = Reply {
        status: status::OK,
        nonce: 0xfeed_beef,
        reason: reason::NONE,
        http_status: 200,
        connect_ms: 3,
        handshake_ms: 412,
        total_ms: 430,
        body_len: 11,
        inline: b"lab tls ok\n".to_vec(),
    };
    let frame = reply.encode();
    assert_eq!(frame.len(), REPLY_HEAD_LEN + 11);
    assert_eq!(Reply::decode(&frame), Some(reply));

    let full = Reply { inline: vec![7; INLINE_BODY_MAX + 100], ..Reply::plain(status::OK, 1) };
    let frame = full.encode();
    assert_eq!(frame.len(), nexus_abi::IPC_PAYLOAD_MAX, "the largest reply is one IPC frame");
    assert_eq!(Reply::decode(&frame).expect("decodes").inline.len(), INLINE_BODY_MAX);
}

#[test]
fn test_reject_reply_of_another_shape() {
    let frame = Reply::refused(5, reason::BAD_CHAIN).encode();
    assert_eq!(Reply::decode(&frame[..REPLY_HEAD_LEN - 1]), None);
    let mut long = frame.clone();
    long.push(0);
    assert_eq!(Reply::decode(&long), None, "bytes beyond inline_len");
    let mut request_op = frame.clone();
    request_op[3] = 1;
    assert_eq!(Reply::decode(&request_op), None);
    let mut other_family = frame;
    other_family[1] = b'M';
    assert_eq!(Reply::decode(&other_family), None);
}

#[test]
fn every_refusal_has_one_byte_and_the_librarys_label() {
    let rejects = [
        Reject::BadChain,
        Reject::NameMismatch,
        Reject::Expired,
        Reject::NotYetValid,
        Reject::Unpinned,
        Reject::NoTrustedTime,
        Reject::UnsupportedAlgorithm,
        Reject::WeakKey,
        Reject::BadEncoding,
        Reject::Oversize,
        Reject::ProtocolVersion,
        Reject::PeerAlert,
        Reject::Entropy,
        Reject::Truncated,
        Reject::Malformed,
    ];
    let mut errors: Vec<FetchError> = rejects.iter().map(|r| FetchError::Tls(*r)).collect();
    errors.extend([
        FetchError::PlaintextScheme,
        FetchError::HostSyntax,
        FetchError::PathSyntax,
        FetchError::UrlTooLong,
        FetchError::HeaderBlockOversize,
        FetchError::TooManyHeaders,
        FetchError::BadChunkSize,
        FetchError::BodyOverCap,
        FetchError::Truncated,
        FetchError::Malformed,
        FetchError::Net(NetError::Disconnected),
    ]);
    let mut seen = std::collections::BTreeMap::new();
    for error in &errors {
        let byte = reason::of_fetch(error);
        assert_ne!(byte, reason::NONE, "{error:?}");
        assert_eq!(reason::label(byte), error.label(), "{error:?}");
        // One byte per label: two variants share a byte only when they share the label.
        assert_eq!(*seen.entry(byte).or_insert(error.label()), error.label());
    }
    assert_eq!(reason::label(200), "unknown");
    assert_eq!(status::label(status::BUSY), "busy");
    assert_eq!(status::label(200), "unknown");
}
