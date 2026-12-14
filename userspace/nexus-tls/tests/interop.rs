// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! G4 (RFC-0129 §Proof): our client — pure-Rust provider, our verifier, our sans-IO stream —
//! against an independent TLS 1.3 server (rustls over ring) through an in-memory socket that
//! keeps the `WouldBlock` contract and takes at most `SOCKET_CHUNK` bytes per write.

use nexus_net::{NetError, TcpStream};
use nexus_tls::{
    ClientContext, Clock, Entropy, EntropyError, Pin, PinEntry, PinPolicy, PinSet, Reject,
    TlsError, TlsStream, TrustStore,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Inside every fixture's validity (2026-01-01 .. 2036-01-01).
const NOW: u64 = 1_798_761_600;
const SOCKET_CHUNK: usize = 1500;
const MAX_ROUNDS: usize = 10_000;

struct FixedClock(Option<u64>);
impl Clock for FixedClock {
    fn unix_now(&self) -> Option<u64> {
        self.0
    }
}

/// Deterministic but never repeating: a counter run through a byte mix.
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
        7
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
        let mut w = self.0.borrow_mut();
        if w.server_gone {
            return Err(NetError::Disconnected);
        }
        let n = buf.len().min(SOCKET_CHUNK);
        w.to_server.extend(&buf[..n]);
        Ok(n)
    }
    fn close(&mut self) {}
}

struct Server {
    conn: ServerConnection,
    wire: Rc<RefCell<Wire>>,
    received: Vec<u8>,
}

impl Server {
    fn new(config: ServerConfig, wire: Rc<RefCell<Wire>>) -> Self {
        let mut conn = ServerConnection::new(Arc::new(config)).expect("server connection");
        // The test hands the server whole bodies; the client side is what is bounded here.
        conn.set_buffer_limit(None);
        Self { conn, wire, received: Vec::new() }
    }

    /// Moves bytes both ways once. A server-side TLS error ends its side (alert already queued).
    fn pump(&mut self) {
        let incoming: Vec<u8> = self.wire.borrow_mut().to_server.drain(..).collect();
        let mut rd = &incoming[..];
        while !rd.is_empty() {
            if self.conn.read_tls(&mut rd).is_err() {
                break;
            }
            if self.conn.process_new_packets().is_err() {
                break;
            }
        }
        let mut plain = [0u8; 4096];
        while let Ok(n) = self.conn.reader().read(&mut plain) {
            if n == 0 {
                break;
            }
            self.received.extend_from_slice(&plain[..n]);
        }
        let mut out = Vec::new();
        while self.conn.wants_write() {
            if self.conn.write_tls(&mut out).is_err() {
                break;
            }
        }
        self.wire.borrow_mut().to_client.extend(out);
    }

    fn send(&mut self, data: &[u8]) {
        self.conn.writer().write_all(data).expect("server write");
        self.pump();
    }
}

fn der(bytes: &'static [u8]) -> CertificateDer<'static> {
    CertificateDer::from(bytes)
}

fn server_config(leaf: &'static [u8], key: &'static [u8], chain: &[&'static [u8]]) -> ServerConfig {
    let mut certs = vec![der(leaf)];
    certs.extend(chain.iter().map(|c| der(c)));
    ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("tls13")
        .with_no_client_auth()
        .with_single_cert(certs, PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)))
        .expect("server cert")
}

fn ec_server() -> ServerConfig {
    server_config(
        include_bytes!("fixtures/ec-leaf.der"),
        include_bytes!("fixtures/ec-leaf.key.der"),
        &[include_bytes!("fixtures/ec-int.der")],
    )
}

fn context(pins: PinSet, policy: PinPolicy, now: Option<u64>) -> ClientContext {
    let entropy: &'static dyn Entropy = Box::leak(Box::new(CounterEntropy(AtomicU64::new(1))));
    let store = TrustStore::from_roots(&[include_bytes!("fixtures/ec-root.der")]).expect("roots");
    ClientContext::new(entropy, Arc::new(FixedClock(now)), store, pins, policy).expect("context")
}

fn pins_for(host: &str, pins: &[Pin]) -> PinSet {
    let entry = PinEntry { host, include_subdomains: false, pins };
    PinSet::from_bundle(&PinSet::encode_bundle(&[entry]).expect("encodes")).expect("loads")
}

/// A client stream and the server behind it, before the handshake.
fn pair(ctx: &ClientContext, name: &str, config: ServerConfig) -> (TlsStream<ClientEnd>, Server) {
    let wire = Rc::new(RefCell::new(Wire::default()));
    let tls = ctx.connect(name, ClientEnd(wire.clone())).expect("connect");
    (tls, Server::new(config, wire))
}

/// Drives the handshake, pumping the server whenever the client waits on the socket.
fn handshake(tls: &mut TlsStream<ClientEnd>, server: &mut Server) -> Result<(), TlsError> {
    for _ in 0..MAX_ROUNDS {
        match tls.handshake() {
            Ok(()) if tls.is_established() => return Ok(()),
            Ok(()) | Err(TlsError::WouldBlock) => server.pump(),
            Err(e) => return Err(e),
        }
    }
    panic!("handshake did not finish");
}

fn established() -> (TlsStream<ClientEnd>, Server) {
    let ctx = context(PinSet::empty(), PinPolicy::WhereDeclared, Some(NOW));
    let (mut tls, mut server) = pair(&ctx, "fetch.test", ec_server());
    handshake(&mut tls, &mut server).expect("handshake");
    (tls, server)
}

/// Reads until `want` bytes arrived or the stream ends.
fn read_all(
    tls: &mut TlsStream<ClientEnd>,
    server: &mut Server,
    want: usize,
) -> (Vec<u8>, TlsError) {
    let mut got = Vec::new();
    let mut buf = [0u8; 3000];
    for _ in 0..MAX_ROUNDS {
        match tls.read(&mut buf) {
            Ok(n) => {
                got.extend_from_slice(&buf[..n]);
                if got.len() >= want {
                    return (got, TlsError::WouldBlock);
                }
            }
            Err(TlsError::WouldBlock) => server.pump(),
            Err(e) => return (got, e),
        }
    }
    panic!("read did not finish");
}

#[test]
fn handshake_and_both_directions() {
    let (mut tls, mut server) = established();

    let request = b"GET / HTTP/1.1\r\nHost: fetch.test\r\n\r\n";
    let mut sent = 0;
    while sent < request.len() {
        match tls.write(&request[sent..]) {
            Ok(n) => sent += n,
            Err(TlsError::WouldBlock) => {}
            Err(e) => panic!("write: {e:?}"),
        }
        server.pump();
    }
    while tls.flush() == Err(TlsError::WouldBlock) {
        server.pump();
    }
    server.pump();
    assert_eq!(server.received, request);

    let body: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    server.send(&body);
    let (got, _) = read_all(&mut tls, &mut server, body.len());
    assert_eq!(got, body);
}

#[test]
fn a_large_write_crosses_the_socket_in_pieces() {
    let (mut tls, mut server) = established();
    let data: Vec<u8> = (0..70_000u32).map(|i| (i % 253) as u8).collect();
    let mut sent = 0;
    for _ in 0..MAX_ROUNDS {
        if sent == data.len() && tls.flush().is_ok() {
            break;
        }
        if sent < data.len() {
            match tls.write(&data[sent..]) {
                Ok(n) => sent += n,
                Err(TlsError::WouldBlock) => {}
                Err(e) => panic!("write: {e:?}"),
            }
        }
        server.pump();
    }
    server.pump();
    assert_eq!(server.received, data);
}

#[test]
fn close_notify_ends_the_stream_cleanly() {
    let (mut tls, mut server) = established();
    server.send(b"bye");
    server.conn.send_close_notify();
    server.pump();
    let (got, end) = read_all(&mut tls, &mut server, usize::MAX);
    assert_eq!(got, b"bye");
    assert_eq!(end, TlsError::Closed);
    assert_eq!(tls.read(&mut [0u8; 8]), Err(TlsError::Closed));
}

#[test]
fn test_reject_truncated_stream() {
    let (mut tls, mut server) = established();
    server.send(b"partial");
    server.wire.borrow_mut().server_gone = true;
    let (got, end) = read_all(&mut tls, &mut server, usize::MAX);
    assert_eq!(got, b"partial");
    assert_eq!(end, TlsError::Reject(Reject::Truncated));
    assert_eq!(tls.read(&mut [0u8; 8]), Err(TlsError::Reject(Reject::Truncated)), "sticky");
}

#[test]
fn test_reject_name_mismatch_in_handshake() {
    let ctx = context(PinSet::empty(), PinPolicy::WhereDeclared, Some(NOW));
    let (mut tls, mut server) = pair(&ctx, "other.test", ec_server());
    assert_eq!(handshake(&mut tls, &mut server), Err(TlsError::Reject(Reject::NameMismatch)));
}

#[test]
fn test_reject_bad_chain_in_handshake() {
    let ctx = context(PinSet::empty(), PinPolicy::WhereDeclared, Some(NOW));
    let rogue = server_config(
        include_bytes!("fixtures/rogue-leaf.der"),
        include_bytes!("fixtures/rogue-leaf.key.der"),
        &[],
    );
    let (mut tls, mut server) = pair(&ctx, "fetch.test", rogue);
    assert_eq!(handshake(&mut tls, &mut server), Err(TlsError::Reject(Reject::BadChain)));
}

#[test]
fn test_reject_expired_in_handshake() {
    let ctx = context(PinSet::empty(), PinPolicy::WhereDeclared, Some(2_082_844_800)); // a day after notAfter
    let (mut tls, mut server) = pair(&ctx, "fetch.test", ec_server());
    assert_eq!(handshake(&mut tls, &mut server), Err(TlsError::Reject(Reject::Expired)));
}

#[test]
fn test_reject_unpinned_in_handshake() {
    let wrong = PinSet::spki_sha256(include_bytes!("fixtures/rogue-root.spki.der"));
    let ctx = context(pins_for("fetch.test", &[wrong]), PinPolicy::Required, Some(NOW));
    let (mut tls, mut server) = pair(&ctx, "fetch.test", ec_server());
    assert_eq!(handshake(&mut tls, &mut server), Err(TlsError::Reject(Reject::Unpinned)));
}

#[test]
fn a_pin_on_the_intermediate_is_accepted_in_handshake() {
    let pin = PinSet::spki_sha256(include_bytes!("fixtures/ec-int.spki.der"));
    let ctx = context(pins_for("fetch.test", &[pin]), PinPolicy::Required, Some(NOW));
    let (mut tls, mut server) = pair(&ctx, "fetch.test", ec_server());
    assert_eq!(handshake(&mut tls, &mut server), Ok(()));
}

#[test]
fn ed25519_and_rsa_servers_complete_the_handshake() {
    let ctx = context(PinSet::empty(), PinPolicy::WhereDeclared, Some(NOW));
    let ed = server_config(
        include_bytes!("fixtures/ed-leaf.der"),
        include_bytes!("fixtures/ed-leaf.key.der"),
        &[include_bytes!("fixtures/ec-int.der")],
    );
    let (mut tls, mut server) = pair(&ctx, "fetch.test", ed);
    assert_eq!(handshake(&mut tls, &mut server), Ok(()));

    let entropy: &'static dyn Entropy = Box::leak(Box::new(CounterEntropy(AtomicU64::new(9))));
    let store = TrustStore::from_roots(&[include_bytes!("fixtures/rsa-root.der")]).expect("roots");
    let rsa_ctx = ClientContext::new(
        entropy,
        Arc::new(FixedClock(Some(NOW))),
        store,
        PinSet::empty(),
        PinPolicy::WhereDeclared,
    )
    .expect("context");
    let rsa = server_config(
        include_bytes!("fixtures/rsa-leaf.der"),
        include_bytes!("fixtures/rsa-leaf.key.der"),
        &[],
    );
    let (mut tls, mut server) = pair(&rsa_ctx, "fetch.test", rsa);
    assert_eq!(handshake(&mut tls, &mut server), Ok(()));
}

#[test]
fn test_reject_tls12_only_server() {
    let ctx = context(PinSet::empty(), PinPolicy::WhereDeclared, Some(NOW));
    let tls12 =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS12])
            .expect("tls12")
            .with_no_client_auth()
            .with_single_cert(
                vec![
                    der(include_bytes!("fixtures/ec-leaf.der")),
                    der(include_bytes!("fixtures/ec-int.der")),
                ],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                    &include_bytes!("fixtures/ec-leaf.key.der")[..],
                )),
            )
            .expect("server cert");
    let (mut tls, mut server) = pair(&ctx, "fetch.test", tls12);
    let refused = handshake(&mut tls, &mut server);
    // The server answers our TLS-1.3-only hello with a protocol_version alert.
    assert_eq!(refused, Err(TlsError::Reject(Reject::PeerAlert)));
}

#[test]
fn test_reject_no_trusted_time_before_a_byte() {
    let ctx = context(PinSet::empty(), PinPolicy::WhereDeclared, None);
    let wire = Rc::new(RefCell::new(Wire::default()));
    let refused = ctx.connect("fetch.test", ClientEnd(wire.clone()));
    assert!(matches!(refused, Err(Reject::NoTrustedTime)));
    assert!(wire.borrow().to_server.is_empty(), "nothing reached the socket");
}
