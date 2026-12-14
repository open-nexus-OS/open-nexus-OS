// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! G5 (TASK-0193 P1): the https target, the request, and the bounded response parser with every
//! reject named. Byte-by-byte feeding proves the parser is independent of how records split.

use fetch::{FetchError, ResponseParser, Status, Target, MAX_HEADERS, MAX_HEAD_BYTES, MAX_URL_LEN};
use proptest::prelude::*;

fn run(resp: &[u8], cap: u64, split: usize) -> (Result<Option<Status>, FetchError>, Vec<u8>) {
    let mut p = ResponseParser::new(cap);
    let mut body = Vec::new();
    let mut head = None;
    for piece in resp.chunks(split.max(1)) {
        match p.push(piece, &mut |b| body.extend_from_slice(b)) {
            Ok(push) => {
                if push.head.is_some() {
                    head = push.head;
                }
            }
            Err(e) => return (Err(e), body),
        }
    }
    (p.eof().map(|()| head), body)
}

#[test]
fn target_parses_https_only() {
    let t = Target::parse("https://Fetch.Test/a/b?c=d#frag").expect("parses");
    assert_eq!((t.host(), t.port(), t.path()), ("fetch.test", 443, "/a/b?c=d"));
    assert_eq!(Target::parse("https://fetch.test:8443").map(|t| t.port()), Ok(8443));
    assert_eq!(
        Target::parse("https://fetch.test?x").map(|t| t.path().to_string()),
        Ok("/?x".to_string())
    );
    let req = String::from_utf8(Target::parse("https://fetch.test:8443/x").expect("ok").request())
        .expect("ascii");
    assert!(req.starts_with("GET /x HTTP/1.1\r\nHost: fetch.test:8443\r\n"));
    assert!(req.ends_with("Connection: close\r\n\r\n"));
}

#[test]
fn test_reject_plaintext_scheme() {
    for u in ["http://fetch.test/", "ftp://fetch.test", "fetch.test/x", "//fetch.test"] {
        assert_eq!(Target::parse(u), Err(FetchError::PlaintextScheme), "{u}");
    }
}

#[test]
fn test_reject_host_syntax() {
    for u in [
        "https://",
        "https://user@fetch.test/",
        "https://fetch..test/",
        "https://-fetch.test/",
        "https://fetch.test:0/",
        "https://fetch.test:65536/",
        "https://fetch.test:/",
        "https://fe tch.test/",
        "https://[::1]/",
    ] {
        assert_eq!(Target::parse(u), Err(FetchError::HostSyntax), "{u}");
    }
    let long = format!("https://{}.test/", "a".repeat(250));
    assert_eq!(Target::parse(&long), Err(FetchError::HostSyntax));
    let huge = format!("https://fetch.test/{}", "a".repeat(MAX_URL_LEN));
    assert_eq!(Target::parse(&huge), Err(FetchError::UrlTooLong));
    assert_eq!(Target::parse("https://fetch.test/a b"), Err(FetchError::PathSyntax));
}

#[test]
fn content_length_body() {
    let r = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
    for split in [1, 3, 7, r.len()] {
        let (head, body) = run(r, 1024, split);
        let head = head.expect("complete").expect("head");
        assert_eq!((head.code, head.content_length), (200, Some(5)));
        assert_eq!(body, b"hello", "split {split}");
    }
}

#[test]
fn chunked_body_with_extension_and_trailer() {
    let r = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\n6\r\n world\r\n0\r\nX-T: 1\r\n\r\n";
    for split in [1, 2, 5, r.len()] {
        let (head, body) = run(r, 1024, split);
        assert_eq!(head.expect("complete").map(|h| h.code), Some(200));
        assert_eq!(body, b"hello world", "split {split}");
    }
}

#[test]
fn close_delimited_body() {
    let (head, body) = run(b"HTTP/1.1 200 OK\r\n\r\nuntil close", 1024, 4);
    assert_eq!(head.expect("eof ends it").map(|h| h.code), Some(200));
    assert_eq!(body, b"until close");
}

#[test]
fn interim_1xx_is_skipped_and_204_has_no_body() {
    let (head, body) =
        run(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n", 1024, 3);
    assert_eq!(head.expect("complete").map(|h| h.code), Some(204));
    assert!(body.is_empty());
}

#[test]
fn redirect_is_returned_not_followed() {
    let (head, _) = run(
        b"HTTP/1.1 302 Found\r\nLocation: https://other.test/x\r\nContent-Length: 0\r\n\r\n",
        64,
        64,
    );
    let head = head.expect("complete").expect("head");
    assert_eq!(head.code, 302);
    assert_eq!(head.location.as_deref(), Some("https://other.test/x"));
}

#[test]
fn test_reject_truncated_body() {
    let (r, body) = run(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort", 1024, 64);
    assert_eq!(r, Err(FetchError::Truncated));
    assert_eq!(body, b"short");
    let (r, _) = run(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel", 1024, 64);
    assert_eq!(r, Err(FetchError::Truncated));
    let (r, _) = run(b"HTTP/1.1 200 OK\r\nContent-Le", 1024, 64);
    assert_eq!(r, Err(FetchError::Truncated));
}

#[test]
fn test_reject_header_block_oversize() {
    let mut r = b"HTTP/1.1 200 OK\r\nX: ".to_vec();
    r.extend(std::iter::repeat_n(b'a', MAX_HEAD_BYTES));
    let (res, _) = run(&r, 1024, 512);
    assert_eq!(res, Err(FetchError::HeaderBlockOversize));
}

#[test]
fn test_reject_too_many_headers() {
    let mut r = b"HTTP/1.1 200 OK\r\n".to_vec();
    for i in 0..=MAX_HEADERS {
        r.extend(format!("X-{i}: v\r\n").bytes());
    }
    r.extend(b"\r\n");
    assert_eq!(run(&r, 1024, r.len()).0, Err(FetchError::TooManyHeaders));
}

#[test]
fn test_reject_bad_chunk_size() {
    for bad in [&b"zz\r\n"[..], b"\r\n", b"1234567890abcdef0\r\n", b"5\r\nhelloXX"] {
        let mut r = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        r.extend_from_slice(bad);
        assert_eq!(
            run(&r, 1024, 1).0,
            Err(FetchError::BadChunkSize),
            "{:?}",
            String::from_utf8_lossy(bad)
        );
    }
    let mut long = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;".to_vec();
    long.extend(std::iter::repeat_n(b'x', 100));
    assert_eq!(run(&long, 1024, 7).0, Err(FetchError::BadChunkSize));
}

#[test]
fn test_reject_body_over_cap() {
    let (r, body) = run(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789", 4, 3);
    assert_eq!(r, Err(FetchError::BodyOverCap));
    assert_eq!(body, b"0123", "the prefix up to the cap is delivered");
}

#[test]
fn test_reject_ambiguous_framing() {
    for r in [
        &b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
        b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
        b"HTTP/1.0 200 OK\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\nextra",
    ] {
        assert_eq!(
            run(r, 1024, r.len()).0,
            Err(FetchError::Malformed),
            "{:?}",
            String::from_utf8_lossy(r)
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]

    #[test]
    fn parser_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..4096), split in 1usize..64) {
        let mut r = b"HTTP/1.1 200 OK\r\n".to_vec();
        r.extend_from_slice(&bytes);
        let _ = run(&r, 512, split);
        let _ = run(&bytes, 512, split);
    }

    #[test]
    fn target_never_panics(s in "\\PC{0,300}") {
        let _ = Target::parse(&s);
        let _ = Target::parse(&format!("https://{s}"));
    }
}
