// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Userspace networking contract: the client trait (`Net`) and socket contract v2
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 9 unit tests here, the v2 modules' own
//!
//! PUBLIC API:
//!   - NetError: cross-backend error model (`WouldBlock` = not ready, the socket's event says
//!     when; `TimedOut` = the protocol gave up)
//!   - NetIpAddr/NetSocketAddr: basic address types (IPv4-only v1)
//!   - Buffer bounds: MAX_UDP_DATAGRAM_BYTES, MAX_TCP_WRITE_BYTES
//!   - The client trait (RFC-0105 §3): Net, UdpSocket, TcpListener, TcpStream — no deadline
//!     anywhere; a caller waits for its socket's event (`Net::wait_for`), never retries
//!   - Fake backend (host tests): fake::FakeNet (raises the same events)
//!   - Socket contract v2 (RFC-0105 §2): `wire`, `layout`, `window`, `records` and THE client
//!     library `client` (`Session` on the OS; its pure halves host-tested)
//!
//! TEST_SCENARIOS (implemented):
//!   - udp_payload_is_bounded()
//!   - tcp_write_is_bounded()
//!   - socket_addr_constructor_is_stable()
//!   - fake_udp_delivers_datagrams_deterministically()
//!   - fake_tcp_connect_and_accept()
//!   - fake_accept_would_block_then_accepted_event()
//!   - fake_read_would_block_then_readable_event()
//!   - fake_udp_multibind_broadcasts_to_all_receivers()
//!   - fake_close_raises_closed_and_ends_a_wait()
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#![cfg_attr(nexus_env = "os", no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use core::fmt;

/// THE client library of socket contract v2: session, sockets, waits (RFC-0105 §2).
pub mod client;
/// Socket contract v2's shared objects: session, TCP and UDP layouts, the event codec.
pub mod layout;
/// UDP records over an RFC-0125 ring (the UDP socket object's rings).
pub mod records;
/// The TCP window protocol over a socket object (RFC-0105 §2): stack side and client side.
pub mod window;
/// Socket contract v2's control frames (RFC-0105 §2).
pub mod wire;

/// Max UDP payload size supported by the v1 facade (bounded by contract).
pub const MAX_UDP_DATAGRAM_BYTES: usize = 1500;

/// Max bytes accepted by a single TCP write call in the v1 facade.
pub const MAX_TCP_WRITE_BYTES: usize = 16 * 1024;

pub use layout::Event;

/// IPv4 address (v1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NetIpAddrV4(pub [u8; 4]);

/// Socket address (IPv4, v1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NetSocketAddrV4 {
    pub ip: NetIpAddrV4,
    pub port: u16,
}

/// Minimal sockets facade error model (v1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// Feature is not available in this build/backend.
    Unsupported,
    /// Not ready now: the socket's event says when (`Net::wait_for`) — never a retry invitation.
    WouldBlock,
    /// The protocol gave up (a peer that never answered); no caller deadline exists.
    TimedOut,
    /// Input was invalid (address/length/state).
    InvalidInput(&'static str),
    /// Bind failed due to address/port in use.
    AddrInUse,
    /// TCP stream is not connected.
    NotConnected,
    /// Peer disconnected/connection reset observed.
    Disconnected,
    /// Bounded internal resources exhausted (explicit backpressure).
    NoBufs,
    /// Unexpected internal failure; must not be used to hide normal flow control.
    Internal(&'static str),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Unsupported => write!(f, "unsupported"),
            NetError::WouldBlock => write!(f, "would block"),
            NetError::TimedOut => write!(f, "timed out"),
            NetError::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            NetError::AddrInUse => write!(f, "address in use"),
            NetError::NotConnected => write!(f, "not connected"),
            NetError::Disconnected => write!(f, "disconnected"),
            NetError::NoBufs => write!(f, "no buffers"),
            NetError::Internal(msg) => write!(f, "internal error: {msg}"),
        }
    }
}

#[cfg(nexus_env = "host")]
impl std::error::Error for NetError {}

impl NetSocketAddrV4 {
    pub fn new(ip: [u8; 4], port: u16) -> Self {
        Self { ip: NetIpAddrV4(ip), port }
    }
}

pub fn validate_udp_payload_len(len: usize) -> Result<(), NetError> {
    if len > MAX_UDP_DATAGRAM_BYTES {
        return Err(NetError::InvalidInput("udp payload too large"));
    }
    Ok(())
}

pub fn validate_tcp_write_len(len: usize) -> Result<(), NetError> {
    if len > MAX_TCP_WRITE_BYTES {
        return Err(NetError::InvalidInput("tcp write too large"));
    }
    Ok(())
}

/// The client trait of a network (RFC-0105 §3): sockets plus the events that say when a socket
/// is ready. No call takes a deadline; `poll`/`next_wake` are the stack's, not a client's.
/// Events are `layout::Event` with the kinds of `layout::event` and `sock` = a socket's
/// `handle()`; an event a waiter did not ask for stays queued.
pub trait Net {
    type Udp: UdpSocket;
    type Listener: TcpListener<Stream = Self::Stream>;
    type Stream: TcpStream;

    fn udp_bind(&mut self, local: NetSocketAddrV4) -> Result<Self::Udp, NetError>;
    fn tcp_listen(
        &mut self,
        local: NetSocketAddrV4,
        backlog: usize,
    ) -> Result<Self::Listener, NetError>;
    /// The socket now; `CONNECTED` or `ERROR` follows as its event.
    fn tcp_connect(&mut self, remote: NetSocketAddrV4) -> Result<Self::Stream, NetError>;
    /// The oldest queued event, without waiting.
    fn next_event(&mut self) -> Option<Event>;
    /// Parks until an event is queued.
    fn wait(&mut self) -> Result<(), NetError>;
    /// Parks until an event `want` accepts is queued and takes it; the others stay queued.
    fn wait_for<F: FnMut(&Event) -> bool>(&mut self, want: F) -> Result<Event, NetError>;
}

pub trait UdpSocket {
    /// Names the socket in events.
    fn handle(&self) -> u32;
    fn local_addr(&self) -> NetSocketAddrV4;
    fn send_to(&mut self, buf: &[u8], remote: NetSocketAddrV4) -> Result<usize, NetError>;
    /// `WouldBlock` = nothing queued: `READABLE` says when.
    fn recv_from(&mut self, buf: &mut [u8]) -> Result<(usize, NetSocketAddrV4), NetError>;
}

pub trait TcpListener {
    type Stream: TcpStream;
    /// Names the listener in events (`ACCEPTED`, `CLOSED`).
    fn handle(&self) -> u32;
    fn local_addr(&self) -> NetSocketAddrV4;
    /// `WouldBlock` = nothing established: `ACCEPTED` says when.
    fn accept(&mut self) -> Result<Self::Stream, NetError>;
    /// Stops listening; a waiter on this listener sees `CLOSED`.
    fn close(&mut self);
}

pub trait TcpStream {
    /// Names the stream in events.
    fn handle(&self) -> u32;
    /// `WouldBlock` = nothing readable: `READABLE` or `CLOSED` says when.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError>;
    /// `WouldBlock` = no room: `WRITABLE` says when.
    fn write(&mut self, buf: &[u8]) -> Result<usize, NetError>;
    fn close(&mut self);
}

#[cfg(nexus_env = "host")]
pub mod fake;

#[cfg(all(test, nexus_env = "host"))]
mod tests {
    use super::*;
    use crate::fake::{loopback, FakeNet};

    #[test]
    fn udp_payload_is_bounded() {
        assert!(validate_udp_payload_len(MAX_UDP_DATAGRAM_BYTES).is_ok());
        assert_eq!(
            validate_udp_payload_len(MAX_UDP_DATAGRAM_BYTES + 1),
            Err(NetError::InvalidInput("udp payload too large"))
        );
    }

    #[test]
    fn tcp_write_is_bounded() {
        assert!(validate_tcp_write_len(MAX_TCP_WRITE_BYTES).is_ok());
        assert_eq!(
            validate_tcp_write_len(MAX_TCP_WRITE_BYTES + 1),
            Err(NetError::InvalidInput("tcp write too large"))
        );
    }

    #[test]
    fn socket_addr_constructor_is_stable() {
        let addr = NetSocketAddrV4::new([10, 0, 2, 15], 1234);
        assert_eq!(addr.ip.0, [10, 0, 2, 15]);
        assert_eq!(addr.port, 1234);
    }

    #[test]
    fn fake_udp_delivers_datagrams_deterministically() {
        let mut net = FakeNet::new();
        let mut a = net.udp_bind(loopback(0)).expect("udp bind a");
        let mut b = net.udp_bind(loopback(0)).expect("udp bind b");

        let msg = b"hello";
        a.send_to(msg, b.local_addr()).expect("udp send");

        let mut buf = [0u8; 64];
        let (n, from) = b.recv_from(&mut buf).expect("udp recv");
        assert_eq!(n, msg.len());
        assert_eq!(&buf[..n], msg);
        assert_eq!(from, a.local_addr());
    }

    #[test]
    fn fake_tcp_connect_and_accept() {
        let mut net = FakeNet::new();
        let mut listener = net.tcp_listen(loopback(0), 1).expect("listen");
        let addr = listener.local_addr();

        let mut client = net.tcp_connect(addr).expect("connect");
        let connected = net.wait_for(|e| e.sock == client.handle()).expect("connected");
        assert_eq!(connected.kind, layout::event::CONNECTED);
        let mut server = listener.accept().expect("accept");

        client.write(b"ping").expect("client write");
        let mut buf = [0u8; 8];
        let n = server.read(&mut buf).expect("server read");
        assert_eq!(&buf[..n], b"ping");
    }

    #[test]
    fn fake_accept_would_block_then_accepted_event() {
        let mut net = FakeNet::new();
        let mut peer = net.clone();
        let mut listener = net.tcp_listen(loopback(0), 1).expect("listen");
        assert!(matches!(listener.accept(), Err(NetError::WouldBlock)));
        assert_eq!(net.next_event(), None, "nothing happened: no event");

        let addr = listener.local_addr();
        let waiter = std::thread::spawn(move || peer.tcp_connect(addr).map(|s| s.handle()));
        let lid = listener.handle();
        let accepted = net
            .wait_for(|e| e.sock == lid && e.kind == layout::event::ACCEPTED)
            .expect("accepted event");
        assert_eq!(accepted.sock, lid);
        assert!(listener.accept().is_ok(), "the level behind the edge");
        assert!(waiter.join().expect("join").is_ok());
    }

    #[test]
    fn fake_read_would_block_then_readable_event() {
        let mut net = FakeNet::new();
        let mut listener = net.tcp_listen(loopback(0), 1).expect("listen");
        let addr = listener.local_addr();
        let mut client = net.tcp_connect(addr).expect("connect");
        let mut server = listener.accept().expect("accept");

        let mut buf = [0u8; 1];
        assert_eq!(server.read(&mut buf), Err(NetError::WouldBlock));
        client.write(b"x").expect("write");
        let sid = server.handle();
        let readable = net
            .wait_for(|e| e.sock == sid && e.kind == layout::event::READABLE)
            .expect("readable event");
        assert_eq!(readable.sock, sid);
        let n = server.read(&mut buf).expect("read");
        assert_eq!(n, 1);
        assert_eq!(buf[0], b'x');
        // Edge, not level: more bytes into a non-empty RX raise nothing new.
        client.write(b"yz").expect("write");
        client.write(b"w").expect("write");
        assert!(net.wait_for(|e| e.sock == sid && e.kind == layout::event::READABLE).is_ok());
        let mut rest = [0u8; 8];
        assert_eq!(server.read(&mut rest), Ok(3));
        while let Some(e) = net.next_event() {
            assert!(!(e.sock == sid && e.kind == layout::event::READABLE), "one edge per fill");
        }
    }

    #[test]
    fn fake_close_raises_closed_and_ends_a_wait() {
        let mut net = FakeNet::new();
        let mut listener = net.tcp_listen(loopback(0), 1).expect("listen");
        let addr = listener.local_addr();
        let mut client = net.tcp_connect(addr).expect("connect");
        let mut server = listener.accept().expect("accept");
        client.write(b"last").expect("write");
        client.close();
        let sid = server.handle();
        let mut seen = Vec::new();
        while seen.len() < 2 {
            seen.push(net.wait_for(|e| e.sock == sid).expect("event").kind);
        }
        assert!(seen.contains(&layout::event::CLOSED));
        // Bytes committed before the close are still read; then the stream is over.
        let mut buf = [0u8; 8];
        assert_eq!(server.read(&mut buf), Ok(4));
        assert_eq!(server.read(&mut buf), Err(NetError::Disconnected));

        let lid = listener.handle();
        listener.close();
        let closed = net.wait_for(|e| e.sock == lid && e.kind == layout::event::CLOSED);
        assert!(closed.is_ok(), "a waiter on a closed listener wakes");
        assert!(listener.accept().is_err(), "a closed listener accepts nothing");
    }

    #[test]
    fn fake_udp_multibind_broadcasts_to_all_receivers() {
        let mut net = FakeNet::new();
        let addr = loopback(0);
        let mut a = net.udp_bind(addr).expect("udp bind a");
        let local = a.local_addr();
        let mut b = net.udp_bind(local).expect("udp bind b");

        let msg = b"hi";
        a.send_to(msg, local).expect("send");

        let mut buf1 = [0u8; 8];
        let mut buf2 = [0u8; 8];
        let (n1, _) = a.recv_from(&mut buf1).expect("recv a");
        let (n2, _) = b.recv_from(&mut buf2).expect("recv b");
        assert_eq!(&buf1[..n1], msg);
        assert_eq!(&buf2[..n2], msg);
    }
}
