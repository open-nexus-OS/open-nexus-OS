// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! fetchd's machine (ADR-0112): the order of the gates (a refused request causes no stack
//! operation), one answer per accepted request on every path with the socket retired first,
//! and a GET against a TLS 1.3 server (rustls over ring) through an in-memory socket.
//! Fixtures: nexus-tls's chain for `fetch.test`.

use fetchd::job::{Env, Fetcher, Link, StackError, Tls, GIVE_UP_NS, MAX_WAITING};
use fetchd::wire::{encode_get, reason, status, Reply, INLINE_BODY_MAX, URL_MAX};
use nexus_net::wire::WireAddr;
use nexus_net::{NetError, TcpStream};
use nexus_tls::{
    ClientContext, Clock, Entropy, EntropyError, PinEntry, PinPolicy, PinSet, TrustStore,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const NOW_UNIX: u64 = 1_798_761_600;
const VIA: WireAddr = WireAddr { ip: [192, 0, 2, 7], port: 8443 };
const SENDER: u64 = 0x5e1f;
const HANDLE: u32 = 9;
const MS: u64 = 1_000_000;

struct FixedClock(Option<u64>);
impl Clock for FixedClock {
    fn unix_now(&self) -> Option<u64> {
        self.0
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
}

struct ClientEnd(Rc<RefCell<Wire>>);

impl TcpStream for ClientEnd {
    fn handle(&self) -> u32 {
        HANDLE
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        let mut w = self.0.borrow_mut();
        if w.to_client.is_empty() {
            return Err(NetError::WouldBlock);
        }
        let n = buf.len().min(w.to_client.len());
        for (dst, src) in buf.iter_mut().zip(w.to_client.drain(..n)) {
            *dst = src;
        }
        Ok(n)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, NetError> {
        self.0.borrow_mut().to_server.extend(buf);
        Ok(buf.len())
    }
    fn close(&mut self) {}
}

/// Everything the machine did outside itself, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
    CapAsked(u64),
    TrustLoaded,
    Resolve(u32, String),
    Connect(WireAddr),
    Retire(u32),
    Answer(u32),
}

struct TestEnv {
    allow: bool,
    trust_on_volume: bool,
    time: Option<u64>,
    /// The hosts with a pin entry.
    pinned: Vec<&'static str>,
    link: Link,
    stack: Result<(), StackError>,
    wire: Rc<RefCell<Wire>>,
    ops: Vec<Op>,
    answers: Vec<(u32, Reply)>,
}

impl TestEnv {
    fn new() -> Self {
        Self {
            allow: true,
            trust_on_volume: true,
            time: Some(NOW_UNIX),
            pinned: vec!["fetch.test"],
            link: Link::Up,
            stack: Ok(()),
            wire: Rc::new(RefCell::new(Wire::default())),
            ops: Vec::new(),
            answers: Vec::new(),
        }
    }

    /// The operations that reached the stack.
    fn stack_ops(&self) -> Vec<&Op> {
        self.ops
            .iter()
            .filter(|op| matches!(op, Op::Resolve(..) | Op::Connect(_) | Op::Retire(_)))
            .collect()
    }

    fn only_answer(&self) -> &Reply {
        assert_eq!(self.answers.len(), 1, "exactly one answer: {:?}", self.answers);
        &self.answers[0].1
    }
}

fn fixture(name: &str) -> &'static [u8] {
    match name {
        "root" => include_bytes!("../../../../userspace/nexus-tls/tests/fixtures/ec-root.der"),
        "root-spki" => {
            include_bytes!("../../../../userspace/nexus-tls/tests/fixtures/ec-root.spki.der")
        }
        "int" => include_bytes!("../../../../userspace/nexus-tls/tests/fixtures/ec-int.der"),
        "leaf" => include_bytes!("../../../../userspace/nexus-tls/tests/fixtures/ec-leaf.der"),
        "leaf-key" => {
            include_bytes!("../../../../userspace/nexus-tls/tests/fixtures/ec-leaf.key.der")
        }
        _ => unreachable!("no such fixture"),
    }
}

impl Env for TestEnv {
    type Stream = ClientEnd;
    type Who = u32;

    fn holds_net_fetch(&mut self, sender: u64) -> bool {
        self.ops.push(Op::CapAsked(sender));
        self.allow
    }

    fn load_tls(&mut self) -> Option<Tls> {
        self.ops.push(Op::TrustLoaded);
        if !self.trust_on_volume {
            return None;
        }
        let pin = [PinSet::spki_sha256(fixture("root-spki"))];
        let entries: Vec<PinEntry<'_>> = self
            .pinned
            .iter()
            .map(|host| PinEntry { host, include_subdomains: false, pins: &pin })
            .collect();
        let pins =
            PinSet::from_bundle(&PinSet::encode_bundle(&entries).expect("pins")).expect("pins");
        let clock: Arc<dyn Clock> = Arc::new(FixedClock(self.time));
        let entropy: &'static dyn Entropy = Box::leak(Box::new(CounterEntropy(AtomicU64::new(5))));
        let store = TrustStore::from_roots(&[fixture("root")]).expect("roots");
        let ctx =
            ClientContext::new(entropy, clock.clone(), store, pins.clone(), PinPolicy::Required)
                .expect("context");
        Some(Tls { ctx, pins, clock })
    }

    fn resolve(&mut self, tag: u32, host: &str) -> Result<(), StackError> {
        self.ops.push(Op::Resolve(tag, host.to_string()));
        self.stack
    }

    fn connect(&mut self, to: WireAddr) -> Result<ClientEnd, StackError> {
        self.ops.push(Op::Connect(to));
        self.stack.map(|()| ClientEnd(self.wire.clone()))
    }

    fn link(&mut self, _stream: &ClientEnd) -> Link {
        self.link
    }

    fn retire(&mut self, handle: u32) {
        self.ops.push(Op::Retire(handle));
    }

    fn answer(&mut self, who: u32, reply: &Reply) {
        self.ops.push(Op::Answer(who));
        self.answers.push((who, reply.clone()));
    }
}

/// The TLS 1.3 peer: answers the first complete request head with `response`.
struct Server {
    conn: ServerConnection,
    wire: Rc<RefCell<Wire>>,
    request: Vec<u8>,
    response: Vec<u8>,
    answered: bool,
}

impl Server {
    fn new(wire: Rc<RefCell<Wire>>, response: &[u8]) -> Self {
        let config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .expect("tls13")
                .with_no_client_auth()
                .with_single_cert(
                    vec![
                        CertificateDer::from(fixture("leaf")),
                        CertificateDer::from(fixture("int")),
                    ],
                    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(fixture("leaf-key"))),
                )
                .expect("server cert");
        let mut conn = ServerConnection::new(Arc::new(config)).expect("server");
        conn.set_buffer_limit(None);
        Self { conn, wire, request: Vec::new(), response: response.to_vec(), answered: false }
    }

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
        }
        let mut out = Vec::new();
        while self.conn.wants_write() {
            if self.conn.write_tls(&mut out).is_err() {
                break;
            }
        }
        self.wire.borrow_mut().to_client.extend(out);
    }
}

fn get(url: &str) -> Vec<u8> {
    encode_get(0x77, Some(VIA), url).expect("frame")
}

/// Drives the running fetch against `server` until it has answered (one ms of clock per round).
fn run(fetcher: &mut Fetcher<TestEnv>, env: &mut TestEnv, server: &mut Server) -> u64 {
    let mut now = 0;
    for _ in 0..2000 {
        if fetcher.is_idle() {
            return now;
        }
        server.pump();
        now += MS;
        fetcher.drive(env, now);
    }
    panic!("the fetch did not end");
}

// ----- the gates, in order ----------------------------------------------------------------

#[test]
fn test_reject_get_malformed_frame() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    let good = get("https://fetch.test/");
    for frame in [&good[..5], &good[..good.len() - 1], &b"FE\x01\x02garbage-here..."[..]] {
        fetcher.request(&mut env, 0, SENDER, frame, 1);
    }
    assert_eq!(env.answers.len(), 3);
    assert!(env.answers.iter().all(|(_, r)| r.status == status::MALFORMED));
    assert_eq!(env.answers[1].1.nonce, 0x77, "the nonce is echoed once the frame holds one");
    // Bounds come first: nobody was asked about a capability, nothing was loaded.
    assert!(env.ops.iter().all(|op| matches!(op, Op::Answer(_))), "{:?}", env.ops);
}

#[test]
fn test_reject_get_url_oversize() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    let mut frame = get(&format!("https://fetch.test/{}", "a".repeat(URL_MAX - 19)));
    frame.push(b'a');
    frame[14..16].copy_from_slice(&((URL_MAX + 1) as u16).to_le_bytes());
    fetcher.request(&mut env, 0, SENDER, &frame, 1);
    assert_eq!(env.only_answer().status, status::MALFORMED);
    assert_eq!(env.ops, [Op::Answer(1)]);
}

#[test]
fn test_reject_get_without_cap() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.allow = false;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 4);
    assert_eq!(env.only_answer(), &Reply::plain(status::DENIED, 0x77));
    // The kernel's sender was asked about, and nothing after the refusal happened: no trust
    // read, no stack operation.
    assert_eq!(env.ops, [Op::CapAsked(SENDER), Op::Answer(4)]);
    assert!(fetcher.is_idle());
}

#[test]
fn test_reject_get_plain_http() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    fetcher.request(&mut env, 0, SENDER, &get("http://fetch.test/"), 1);
    assert_eq!(env.only_answer(), &Reply::refused(0x77, reason::PLAINTEXT_SCHEME));
    assert!(env.stack_ops().is_empty());
    // A URL with an address for a host has no pin entry by construction.
    fetcher.request(&mut env, 0, SENDER, &get("https://192.0.2.7/"), 2);
    assert_eq!(env.answers[1].1.status, status::REFUSED);
    assert!(env.stack_ops().is_empty());
}

#[test]
fn test_reject_unpinned_host_sends_no_connect() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    fetcher.request(&mut env, 0, SENDER, &get("https://other.test/"), 1);
    assert_eq!(env.only_answer(), &Reply::refused(0x77, reason::UNPINNED));
    assert!(env.stack_ops().is_empty(), "{:?}", env.ops);
    assert!(fetcher.is_idle());
}

#[test]
fn test_reject_no_trusted_time_sends_no_connect() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.time = None;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 1);
    assert_eq!(env.only_answer(), &Reply::refused(0x77, reason::NO_TRUSTED_TIME));
    assert!(env.stack_ops().is_empty(), "{:?}", env.ops);
}

#[test]
fn a_missing_trust_set_is_unavailable_and_read_again_at_the_next_request() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.trust_on_volume = false;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 1);
    assert_eq!(env.only_answer(), &Reply::plain(status::UNAVAILABLE, 0x77));
    assert!(env.stack_ops().is_empty());
    env.trust_on_volume = true;
    env.link = Link::Pending;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 2);
    assert_eq!(env.ops.iter().filter(|op| **op == Op::TrustLoaded).count(), 2);
    assert_eq!(env.ops.last(), Some(&Op::Connect(VIA)), "accepted: the connection was started");
    // Loaded once: a third request reads nothing.
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 3);
    assert_eq!(env.ops.iter().filter(|op| **op == Op::TrustLoaded).count(), 2);
}

// ----- one answer per accepted request ----------------------------------------------------

#[test]
fn test_reject_get_over_queue_is_busy() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.link = Link::Pending;
    for who in 0..=MAX_WAITING as u32 {
        fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), who);
    }
    assert!(env.answers.is_empty(), "one runs, {MAX_WAITING} wait");
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 99);
    assert_eq!(env.only_answer(), &Reply::plain(status::BUSY, 0x77));
    assert_eq!(env.answers[0].0, 99, "the one over the queue, at once");
    // Only the running one touched the stack.
    assert_eq!(env.stack_ops(), [&Op::Connect(VIA)]);
}

#[test]
fn test_reject_deadline_answers_timeout_once() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.link = Link::Pending;
    fetcher.request(&mut env, 5 * MS, SENDER, &get("https://fetch.test/"), 1);
    assert_eq!(fetcher.deadline(), Some(5 * MS + GIVE_UP_NS));
    fetcher.expire(&mut env, 5 * MS + GIVE_UP_NS - 1);
    assert!(env.answers.is_empty(), "not due yet");

    fetcher.expire(&mut env, 5 * MS + GIVE_UP_NS);
    let reply = env.only_answer();
    assert_eq!((reply.status, reply.nonce), (status::TIMEOUT, 0x77));
    assert_eq!(reply.total_ms, 20_000);
    // The socket is retired before the answer goes out.
    assert_eq!(env.ops[env.ops.len() - 2..], [Op::Retire(HANDLE), Op::Answer(1)]);
    assert!(fetcher.is_idle());
    assert_eq!(fetcher.deadline(), None);

    // Nothing that arrives later answers again.
    env.link = Link::Up;
    fetcher.drive(&mut env, 6 * MS + GIVE_UP_NS);
    fetcher.expire(&mut env, 2 * GIVE_UP_NS);
    fetcher.session_lost(&mut env, 2 * GIVE_UP_NS);
    fetcher.resolved(&mut env, 2 * GIVE_UP_NS, 1, Some([192, 0, 2, 1]));
    assert_eq!(env.answers.len(), 1);
}

#[test]
fn the_deadline_is_each_requests_own_and_a_due_waiter_never_starts() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.link = Link::Pending;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 1);
    fetcher.request(&mut env, 10 * MS, SENDER, &get("https://fetch.test/"), 2);
    fetcher.request(&mut env, GIVE_UP_NS / 2, SENDER, &get("https://fetch.test/"), 3);

    // The first two are due; the third starts and now holds the deadline.
    fetcher.expire(&mut env, GIVE_UP_NS + 10 * MS);
    let timed_out: Vec<u32> = env.answers.iter().map(|(who, _)| *who).collect();
    assert_eq!(timed_out, [2, 1]);
    assert!(env.answers.iter().all(|(_, r)| r.status == status::TIMEOUT));
    assert_eq!(env.ops.iter().filter(|op| matches!(op, Op::Connect(_))).count(), 2);
    assert_eq!(fetcher.deadline(), Some(GIVE_UP_NS / 2 + GIVE_UP_NS));
}

#[test]
fn test_reject_session_lost_answers_once() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.link = Link::Pending;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 1);
    fetcher.session_lost(&mut env, 3 * MS);
    assert_eq!(env.only_answer().status, status::UNAVAILABLE);
    assert_eq!(env.ops[env.ops.len() - 2..], [Op::Retire(HANDLE), Op::Answer(1)]);
    fetcher.session_lost(&mut env, 4 * MS);
    fetcher.drive(&mut env, 4 * MS);
    assert_eq!(env.answers.len(), 1);
    assert!(fetcher.is_idle());
}

#[test]
fn a_waiting_request_starts_when_the_running_one_ends() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.link = Link::Pending;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 1);
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 2);
    assert_eq!(env.ops.iter().filter(|op| matches!(op, Op::Connect(_))).count(), 1);

    // The first connection fails: its answer, then the second request's connection.
    env.link = Link::Down;
    fetcher.drive(&mut env, MS);
    let ends: Vec<(u32, u8)> = env.answers.iter().map(|(who, r)| (*who, r.status)).collect();
    assert_eq!(ends, [(1, status::UNREACHABLE), (2, status::UNREACHABLE)]);
    assert_eq!(env.ops.iter().filter(|op| matches!(op, Op::Connect(_))).count(), 2);
    assert_eq!(env.ops.iter().filter(|op| matches!(op, Op::Retire(_))).count(), 2);
    assert!(fetcher.is_idle());
}

#[test]
fn a_stack_without_a_session_is_unavailable_and_a_refused_connect_unreachable() {
    for (stack, want) in
        [(StackError::NoSession, status::UNAVAILABLE), (StackError::Refused, status::UNREACHABLE)]
    {
        let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
        env.stack = Err(stack);
        fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/"), 1);
        assert_eq!(env.only_answer().status, want);
        // No socket came to be, so none is retired.
        assert_eq!(env.stack_ops(), [&Op::Connect(VIA)]);
    }
}

// ----- the name ------------------------------------------------------------------------------

#[test]
fn without_via_the_name_is_resolved_and_the_urls_port_is_used() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    env.link = Link::Pending;
    let frame = encode_get(1, None, "https://fetch.test:8443/x").expect("frame");
    fetcher.request(&mut env, 0, SENDER, &frame, 1);
    let Some(Op::Resolve(tag, host)) = env.ops.last().cloned() else {
        panic!("a resolve was asked: {:?}", env.ops)
    };
    assert_eq!(host, "fetch.test");
    // Another tag's answer is not this request's.
    fetcher.resolved(&mut env, MS, tag.wrapping_add(1), Some([192, 0, 2, 1]));
    assert_eq!(env.ops.iter().filter(|op| matches!(op, Op::Connect(_))).count(), 0);
    fetcher.resolved(&mut env, MS, tag, Some([192, 0, 2, 9]));
    assert_eq!(env.ops.last(), Some(&Op::Connect(WireAddr { ip: [192, 0, 2, 9], port: 8443 })));
    assert!(env.answers.is_empty());
}

#[test]
fn a_name_without_an_address_is_unreachable() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    let frame = encode_get(1, None, "https://fetch.test/").expect("frame");
    fetcher.request(&mut env, 0, SENDER, &frame, 1);
    let Some(Op::Resolve(tag, _)) = env.ops.last().cloned() else { panic!("resolve") };
    fetcher.resolved(&mut env, MS, tag, None);
    assert_eq!(env.only_answer().status, status::UNREACHABLE);
    assert!(env.stack_ops().iter().all(|op| matches!(op, Op::Resolve(..))));
}

// ----- against a TLS 1.3 server ------------------------------------------------------------

#[test]
fn a_get_is_answered_with_the_status_the_body_and_the_timings() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    let mut server =
        Server::new(env.wire.clone(), b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nlab tls ok\n");
    env.link = Link::Pending;
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/hello"), 6);
    // Three rounds until the connection stands: that is the connect time.
    fetcher.drive(&mut env, MS);
    fetcher.drive(&mut env, 2 * MS);
    env.link = Link::Up;
    fetcher.drive(&mut env, 3 * MS);
    let mut now = 3 * MS;
    while !fetcher.is_idle() {
        server.pump();
        now += MS;
        fetcher.drive(&mut env, now);
        assert!(now < 2000 * MS, "the fetch did not end");
    }

    let reply = env.only_answer();
    assert_eq!((reply.status, reply.reason, reply.http_status), (status::OK, reason::NONE, 200));
    assert_eq!(reply.inline, b"lab tls ok\n");
    assert_eq!(reply.body_len, 11);
    assert_eq!(reply.connect_ms, 3);
    assert!(reply.handshake_ms >= 1, "the handshake took rounds");
    assert_eq!(u64::from(reply.total_ms), now / MS);
    assert!(server.request.starts_with(b"GET /hello HTTP/1.1\r\nHost: fetch.test\r\n"));
    // One connection to the address beside the URL, retired before the one answer.
    assert_eq!(env.stack_ops(), [&Op::Connect(VIA), &Op::Retire(HANDLE)]);
    assert_eq!(env.ops.last(), Some(&Op::Answer(6)));
}

#[test]
fn a_redirect_is_returned_and_never_followed() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    let mut server = Server::new(
        env.wire.clone(),
        b"HTTP/1.1 302 Found\r\nLocation: https://fetch.test/b\r\nContent-Length: 0\r\n\r\n",
    );
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/a"), 1);
    run(&mut fetcher, &mut env, &mut server);
    let reply = env.only_answer();
    assert_eq!((reply.status, reply.http_status), (status::OK, 302));
    assert_eq!(env.ops.iter().filter(|op| matches!(op, Op::Connect(_))).count(), 1);
}

#[test]
fn a_body_above_one_frame_is_refused() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    let mut response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    for _ in 0..3 {
        response.extend_from_slice(b"1000\r\n");
        response.extend_from_slice(&[b'x'; 0x1000]);
        response.extend_from_slice(b"\r\n");
    }
    response.extend_from_slice(b"0\r\n\r\n");
    let mut server = Server::new(env.wire.clone(), &response);
    fetcher.request(&mut env, 0, SENDER, &get("https://fetch.test/big"), 1);
    run(&mut fetcher, &mut env, &mut server);
    let reply = env.only_answer();
    assert_eq!((reply.status, reply.reason), (status::REFUSED, reason::BODY_OVER_CAP));
    assert!(reply.inline.len() <= INLINE_BODY_MAX);
    assert!(reply.encode().len() <= nexus_abi::IPC_PAYLOAD_MAX);
    assert_eq!(env.stack_ops(), [&Op::Connect(VIA), &Op::Retire(HANDLE)]);
}

#[test]
fn test_reject_certificate_for_another_name_before_any_request_byte() {
    let (mut fetcher, mut env) = (Fetcher::new(), TestEnv::new());
    // `wrong.test` has a pin entry, so the connection is made; the server presents
    // `fetch.test`'s certificate.
    env.pinned = vec!["wrong.test"];
    let mut server = Server::new(env.wire.clone(), b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
    fetcher.request(&mut env, 0, SENDER, &get("https://wrong.test/secret-path"), 1);
    run(&mut fetcher, &mut env, &mut server);
    let reply = env.only_answer();
    assert_eq!((reply.status, reply.reason), (status::REFUSED, reason::NAME_MISMATCH));
    server.pump();
    assert!(server.request.is_empty(), "no request byte reached a server that failed validation");
    assert_eq!(env.stack_ops(), [&Op::Connect(VIA), &Op::Retire(HANDLE)]);
}
