// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: DSoftBus host transport over the `nexus-net` client trait (contract-backed). Every
//! blocking point waits for its socket's event (`Net::wait_for`) through its OWN network handle —
//! never under the shared `Mutex<N>`, so an accept parked on the listener cannot hold off a
//! connect of the same node. No deadline, no retry: `WouldBlock` means "the event says when".
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Covered by dsoftbus integration tests (facade transport)
//!
//! TEST_SCENARIOS (implemented):
//!   - `userspace/dsoftbus/tests/facade_transport.rs`: handshake happy path + ping/pong,
//!     auth-failure, an accept parked until an event (ended by `close`)
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#![forbid(unsafe_code)]

use parking_lot::Mutex;
use std::io::{Read, Write};
use std::net::SocketAddr;

use identity::{DeviceId, Identity};
use nexus_net::layout::event;
use nexus_net::{Net, NetError, NetSocketAddrV4, TcpListener, TcpStream};

use crate::{Announcement, AuthError, Session, SessionError, Stream, StreamError};

fn to_v4(addr: SocketAddr) -> Result<NetSocketAddrV4, AuthError> {
    match addr.ip() {
        std::net::IpAddr::V4(v4) => Ok(NetSocketAddrV4::new(v4.octets(), addr.port())),
        std::net::IpAddr::V6(_) => Err(AuthError::Protocol("ipv6 unsupported".into())),
    }
}

fn neterr_to_io(err: NetError) -> std::io::Error {
    match err {
        NetError::WouldBlock => std::io::Error::new(std::io::ErrorKind::WouldBlock, "would block"),
        NetError::TimedOut => std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"),
        NetError::Disconnected => {
            std::io::Error::new(std::io::ErrorKind::ConnectionReset, "disconnected")
        }
        NetError::InvalidInput(msg) => std::io::Error::new(std::io::ErrorKind::InvalidInput, msg),
        other => std::io::Error::other(other.to_string()),
    }
}

/// A stream plus the network handle its waits park on.
struct NetTcpIo<N: Net> {
    net: N,
    inner: N::Stream,
}

impl<N: Net> Read for NetTcpIo<N> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let sock = self.inner.handle();
        loop {
            match self.inner.read(buf) {
                Err(NetError::WouldBlock) => {
                    // RX empty: park until it is not (or the peer closed); the level is re-read.
                    self.net
                        .wait_for(|e| {
                            e.sock == sock && (e.kind == event::READABLE || e.kind == event::CLOSED)
                        })
                        .map_err(neterr_to_io)?;
                }
                other => return other.map_err(neterr_to_io),
            }
        }
    }
}

impl<N: Net> Write for NetTcpIo<N> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let sock = self.inner.handle();
        loop {
            match self.inner.write(buf) {
                Err(NetError::WouldBlock) => {
                    self.net
                        .wait_for(|e| {
                            e.sock == sock && (e.kind == event::WRITABLE || e.kind == event::CLOSED)
                        })
                        .map_err(neterr_to_io)?;
                }
                other => return other.map_err(neterr_to_io),
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Authenticator running over a `nexus-net` backend.
///
/// This is host-first (Phase 0): it allows validating DSoftBus transport behavior against the
/// client contract without OS networking.
pub struct FacadeAuthenticator<N: Net> {
    net: Mutex<N>,
    listener_addr: NetSocketAddrV4,
    listener_handle: u32,
    listener: Mutex<N::Listener>,
    identity: Identity,
    noise_secret: [u8; 32],
    noise_public: [u8; 32],
}

impl<N> FacadeAuthenticator<N>
where
    N: Net + Clone + Send + Sync + 'static,
    N::Stream: Send + 'static,
    N::Listener: Send + 'static,
{
    pub fn new(net: N, bind: SocketAddr, identity: Identity) -> Result<Self, AuthError> {
        let mut net = net;
        let local = to_v4(bind)?;
        let listener = net.tcp_listen(local, 8).map_err(|e| AuthError::Io(neterr_to_io(e)))?;
        let listener_addr = listener.local_addr();
        let listener_handle = listener.handle();

        let (noise_secret, noise_public) = crate::derive_noise_keys(&identity);
        Ok(Self {
            net: Mutex::new(net),
            listener_addr,
            listener_handle,
            listener: Mutex::new(listener),
            identity,
            noise_secret,
            noise_public,
        })
    }

    pub fn local_noise_public(&self) -> [u8; 32] {
        self.noise_public
    }

    pub fn local_port(&self) -> u16 {
        self.listener_addr.port
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// A handle of this node's network for one blocking point (never parked under `self.net`).
    fn waiter(&self) -> N {
        self.net.lock().clone()
    }

    /// Stops listening: an `accept` parked on the listener wakes and returns an error.
    pub fn close(&self) {
        self.listener.lock().close();
    }

    /// The next established connection, authenticated; parks until `ACCEPTED` (or `CLOSED`
    /// after [`Self::close`]).
    pub fn accept(&self) -> Result<FacadeSession<N>, AuthError> {
        let lid = self.listener_handle;
        let stream = loop {
            let accepted = self.listener.lock().accept();
            match accepted {
                Ok(stream) => break stream,
                Err(NetError::WouldBlock) => {
                    self.waiter()
                        .wait_for(|e| {
                            e.sock == lid && (e.kind == event::ACCEPTED || e.kind == event::CLOSED)
                        })
                        .map_err(|e| AuthError::Io(neterr_to_io(e)))?;
                }
                Err(e) => return Err(AuthError::Io(neterr_to_io(e))),
            }
        };
        let mut io = NetTcpIo { net: self.waiter(), inner: stream };
        let (mut transport, device_id) = crate::host::handshake_accept(
            &self.identity,
            &self.noise_secret,
            &self.noise_public,
            &mut io,
        )?;
        let request_id = crate::host::receive_connect_request(&mut io, &mut transport)?;
        if request_id != device_id.as_str() {
            crate::host::send_connect_response(&mut io, &mut transport, false)?;
            return Err(AuthError::Identity("device mismatch".into()));
        }
        crate::host::send_connect_response(&mut io, &mut transport, true)?;
        Ok(FacadeSession { io, transport, remote_device: device_id })
    }

    /// Connects to the announced node; the handshake's reads park on the stream's events.
    pub fn connect(&self, announcement: &Announcement) -> Result<FacadeSession<N>, AuthError> {
        let remote = NetSocketAddrV4::new([127, 0, 0, 1], announcement.port());
        let stream =
            self.net.lock().tcp_connect(remote).map_err(|e| AuthError::Io(neterr_to_io(e)))?;
        let mut io = NetTcpIo { net: self.waiter(), inner: stream };
        let (mut transport, device_id) = crate::host::handshake_connect(
            &self.identity,
            &self.noise_secret,
            &self.noise_public,
            announcement,
            &mut io,
        )?;
        crate::host::send_connect_request(&mut io, &mut transport, self.identity.device_id())?;
        let ok = crate::host::receive_connect_response(&mut io, &mut transport)?;
        if !ok {
            return Err(AuthError::Identity("connection rejected".into()));
        }
        Ok(FacadeSession { io, transport, remote_device: device_id })
    }
}

pub struct FacadeSession<N: Net> {
    io: NetTcpIo<N>,
    transport: snow::TransportState,
    remote_device: DeviceId,
}

impl<N: Net + Send + 'static> Session for FacadeSession<N>
where
    N::Stream: Send + 'static,
{
    type Stream = FacadeStream<N>;

    fn remote_device_id(&self) -> &DeviceId {
        &self.remote_device
    }

    fn into_stream(self) -> Result<Self::Stream, SessionError> {
        Ok(FacadeStream { io: self.io, transport: self.transport })
    }
}

pub struct FacadeStream<N: Net> {
    io: NetTcpIo<N>,
    transport: snow::TransportState,
}

impl<N: Net> Stream for FacadeStream<N> {
    fn send(&mut self, channel: u32, payload: &[u8]) -> Result<(), StreamError> {
        let frame = crate::host::serialize_frame(channel, payload)?;
        let encrypted = crate::host::encrypt_payload(&mut self.transport, &frame)?;
        crate::host::write_frame(&mut self.io, &encrypted).map_err(StreamError::from)
    }

    fn recv(&mut self) -> Result<Option<crate::FramePayload>, StreamError> {
        let frame = crate::host::read_frame(&mut self.io).map_err(StreamError::from)?;
        let bytes = crate::host::decrypt_payload(&mut self.transport, &frame)?;
        crate::host::deserialize_frame(&bytes).map(Some)
    }
}
