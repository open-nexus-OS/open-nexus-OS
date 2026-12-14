// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! G5 over TLS (RFC-0129 §Proof): the step machine against a TLS 1.3 server (rustls over ring)
//! through an in-memory socket with the `WouldBlock` contract. Fixtures: nexus-tls's chain.

use fetch::{Fetch, FetchError, Limits, Reject, Step, Target};
use nexus_net::{NetError, TcpStream};
use nexus_tls::{ClientContext, Clock, Entropy, EntropyError, PinPolicy, PinSet, TrustStore};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const NOW: u64 = 1_798_761_600;
const SOCKET_CHUNK: usize = 1500;
const MAX_ROUNDS: usize = 10_000;

struct FixedClock;
impl Clock for FixedClock {
    fn unix_now(&self) -> Option<u64> {
        Some(NOW)
    }
}

struct CounterEntropy(AtomicU64);
impl Entropy for CounterEntropy {
    fn fill(&self, out: &mut [u8]) -> Result<(), EntropyError> {
        for b in out {
            let x = self.0.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            *b = (x >> 56) as u8;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Wire {
    to_client: VecDeque<u8>,
    to_server: VecDeque<u8>,
    server_gone: bool,
}

struct ClientEnd(Rc<RefCell<Wire>>);

impl TcpStream for ClientEnd {
    fn handle(&self) -> u32 {
        3
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        let mut w = self.0.borrow_mut();
        if w.to_client.is_empty() {
            return if w.server_gone { Ok(0) } else { Err(NetError::WouldBlock) };
        }
        let n = buf.len().min(w.to_client.len());
        for (dst, src) in buf.iter_mut().zip(w.to_client.drain(..n)) {
            *dst = src;
        }
        Ok(n)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, NetError> {
        let n = buf.len().min(SOCKET_CHUNK);
        self.0.borrow_mut().to_server.extend(&buf[..n]);
        Ok(n)
    }
    fn close(&mut self) {}
}

/// A server that answers the first complete request head with `response`, then optionally
/// closes with close_notify or by dropping the connection.
struct Server {
    conn: ServerConnection,
    wire: Rc<RefCell<Wire>>,
    request: Vec<u8>,
    response: Vec<u8>,
    end: End,
    answered: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    KeepOpen,
    CloseNotify,
    Drop,
}

impl Server {
    fn pump(&mut self) {
        let incoming: Vec<u8> = self.wire.borrow_mut().to_server.drain(..).collect();
        let mut rd = &incoming[..];
        while !rd.is_empty() {
            if self.conn.read_tls(&mut rd).is_err() || self.conn.process_new_packets().is_err() {
                break;
            }
        }
        let mut plain = [0u8; 4096];
        while let Ok(n) = self.conn.reader().read(&mut plain) {
            if n == 0 {
                break;
            }
            self.request.extend_from_slice(&plain[..n]);
        }
        if !self.answered && self.request.windows(4).any(|w| w == b"\r\n\r\n") {
            self.answered = true;
            self.conn.writer().write_all(&self.response).expect("server write");
            if self.end == End::CloseNotify {
                self.conn.send_close_notify();
            }
        }
        let mut out = Vec::new();
        while self.conn.wants_write() {
            if self.conn.write_tls(&mut out).is_err() {
                break;
            }
        }
        let mut w = self.wire.borrow_mut();
        w.to_client.extend(out);
        if self.answered && self.end == End::Drop {
            w.server_gone = true;
        }
    }
}

fn fixture(name: &str) -> &'static [u8] {
    match name {
        "root" => include_bytes!("../../nexus-tls/tests/fixtures/ec-root.der"),
        "int" => include_bytes!("../../nexus-tls/tests/fixtures/ec-int.der"),
        "leaf" => include_bytes!("../../nexus-tls/tests/fixtures/ec-leaf.der"),
        "leaf-key" => include_bytes!("../../nexus-tls/tests/fixtures/ec-leaf.key.der"),
        _ => unreachable!("no such fixture"),
    }
}

/// Runs one fetch of `url` against a server sending `response`; returns the outcome, the heads
/// seen, the body delivered and the request the server received.
fn run(
    url: &str,
    response: &[u8],
    end: End,
    limits: Limits,
) -> (Result<(), FetchError>, Vec<u16>, Vec<u8>, Vec<u8>) {
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("tls13")
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(fixture("leaf")), CertificateDer::from(fixture("int"))],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(fixture("leaf-key"))),
            )
            .expect("server cert");
    let mut conn = ServerConnection::new(Arc::new(config)).expect("server");
    conn.set_buffer_limit(None);

    let entropy: &'static dyn Entropy = Box::leak(Box::new(CounterEntropy(AtomicU64::new(5))));
    let store = TrustStore::from_roots(&[fixture("root")]).expect("roots");
    let ctx = ClientContext::new(
        entropy,
        Arc::new(FixedClock),
        store,
        PinSet::empty(),
        PinPolicy::WhereDeclared,
    )
    .expect("context");
    let target = Target::parse(url).expect("url");
    let wire = Rc::new(RefCell::new(Wire::default()));
    let tls = ctx.connect(target.host(), ClientEnd(wire.clone())).expect("connect");
    let mut fetch = Fetch::new(tls, &target, limits);
    let mut server = Server {
        conn,
        wire,
        request: Vec::new(),
        response: response.to_vec(),
        end,
        answered: false,
    };

    let mut heads = Vec::new();
    let mut body = Vec::new();
    for _ in 0..MAX_ROUNDS {
        match fetch.step(&mut |b| body.extend_from_slice(b)) {
            Ok(Step::Pending) => server.pump(),
            Ok(Step::Head(status)) => heads.push(status.code),
            Ok(Step::Done) => return (Ok(()), heads, body, server.request),
            Err(e) => return (Err(e), heads, body, server.request),
        }
    }
    panic!("fetch did not finish");
}

#[test]
fn a_length_delimited_get_over_tls() {
    let body: Vec<u8> = (0..50_000u32).map(|i| (i % 249) as u8).collect();
    let mut response =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    response.extend_from_slice(&body);
    let (end, heads, got, request) =
        run("https://fetch.test/a?b=1", &response, End::KeepOpen, Limits::default());
    assert_eq!(end, Ok(()));
    assert_eq!(heads, [200]);
    assert_eq!(got, body);
    assert!(request.starts_with(b"GET /a?b=1 HTTP/1.1\r\n"), "request line");
}

#[test]
fn a_chunked_get_over_tls() {
    let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
    let (end, heads, got, _) =
        run("https://fetch.test/", response, End::KeepOpen, Limits::default());
    assert_eq!(end, Ok(()));
    assert_eq!(heads, [200]);
    assert_eq!(got, b"hello world");
}

#[test]
fn a_close_delimited_body_needs_close_notify() {
    let response = b"HTTP/1.1 200 OK\r\n\r\nuntil the end";
    let (end, _, got, _) =
        run("https://fetch.test/", response, End::CloseNotify, Limits::default());
    assert_eq!(end, Ok(()));
    assert_eq!(got, b"until the end");
}

#[test]
fn test_reject_close_delimited_body_cut_without_close_notify() {
    let response = b"HTTP/1.1 200 OK\r\n\r\nuntil the";
    let (end, _, _, _) = run("https://fetch.test/", response, End::Drop, Limits::default());
    assert_eq!(end, Err(FetchError::Tls(Reject::Truncated)));
}

#[test]
fn a_redirect_is_returned_not_followed() {
    let response =
        b"HTTP/1.1 301 Moved\r\nLocation: https://other.test/\r\nContent-Length: 0\r\n\r\n";
    let (end, heads, got, _) =
        run("https://fetch.test/", response, End::KeepOpen, Limits::default());
    assert_eq!(end, Ok(()));
    assert_eq!(heads, [301]);
    assert!(got.is_empty());
}

#[test]
fn test_reject_body_over_cap_over_tls() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n";
    let mut full = response.to_vec();
    full.extend_from_slice(&[b'x'; 100]);
    let (end, _, _, _) = run("https://fetch.test/", &full, End::KeepOpen, Limits { body_cap: 10 });
    assert_eq!(end, Err(FetchError::BodyOverCap));
}

#[test]
fn test_reject_name_mismatch_surfaces_as_tls_label() {
    let (end, heads, _, request) =
        run("https://other.test/", b"", End::KeepOpen, Limits::default());
    assert_eq!(end, Err(FetchError::Tls(Reject::NameMismatch)));
    assert_eq!(end.unwrap_err().label(), "name_mismatch");
    assert!(heads.is_empty());
    assert!(request.is_empty(), "no request bytes reached the server");
}
