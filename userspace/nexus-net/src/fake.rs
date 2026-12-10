// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Deterministic in-memory backend of the `Net` client trait for host tests. It raises
//! the events of socket contract v2 (RFC-0105 §2) — `READABLE` when a receive queue goes from
//! empty to non-empty, `ACCEPTED` when a listener gains an established connection, `CONNECTED`
//! at connect, `CLOSED` when the peer or the listener closes — and parks a waiter on a condvar
//! until the event it asked for is queued. An event is kept once per (socket, kind) until a
//! waiter takes it (an edge of a level the socket holds), so the queue is bounded by the
//! sockets and nothing is lost. A clone is the same client of the same network (one queue);
//! `FakeNet::new` makes a new network.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Covered by 9 unit tests in `src/lib.rs` and the dsoftbus facade tests
//!
//! TEST_SCENARIOS (implemented, in `src/lib.rs`):
//!   - fake_udp_delivers_datagrams_deterministically()
//!   - fake_udp_multibind_broadcasts_to_all_receivers()
//!   - fake_tcp_connect_and_accept()
//!   - fake_accept_would_block_then_accepted_event()
//!   - fake_read_would_block_then_readable_event()
//!   - fake_close_raises_closed_and_ends_a_wait()
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::layout::{event, Event};
use crate::{
    validate_tcp_write_len, validate_udp_payload_len, Net, NetError, NetIpAddrV4, NetSocketAddrV4,
    TcpListener, TcpStream, UdpSocket,
};

type UdpDatagram = (Vec<u8>, NetSocketAddrV4);

/// One direction-pair of a connection, seen from one end.
struct Pipe {
    rx: VecDeque<u8>,
    peer: u32,
    /// The peer closed: what is queued is still read, then the stream is over.
    peer_closed: bool,
    closed: bool,
}

#[derive(Default)]
struct State {
    next_handle: u32,
    next_port: u16,
    // UDP sockets per bind address (several binds of one address all receive: broadcast).
    udp_binds: HashMap<NetSocketAddrV4, Vec<u32>>,
    udp_rx: HashMap<u32, VecDeque<UdpDatagram>>,
    listeners: HashMap<NetSocketAddrV4, u32>,
    backlog: HashMap<u32, VecDeque<u32>>,
    pipes: HashMap<u32, Pipe>,
    events: VecDeque<Event>,
}

impl State {
    fn handle(&mut self) -> u32 {
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        self.next_handle
    }

    fn ephemeral(&mut self) -> u16 {
        if self.next_port < 10_000 {
            self.next_port = 10_000;
        }
        let p = self.next_port;
        self.next_port = self.next_port.checked_add(1).unwrap_or(10_000);
        p
    }

    /// Queues an edge once per (socket, kind).
    fn raise(&mut self, kind: u8, sock: u32) {
        if !self.events.iter().any(|e| e.kind == kind && e.sock == sock) {
            self.events.push_back(Event { kind, flags: 0, sock, a: 0, b: 0 });
        }
    }

    /// A socket that is gone takes its queued events along.
    fn forget(&mut self, sock: u32) {
        self.events.retain(|e| e.sock != sock);
    }
}

struct World {
    state: Mutex<State>,
    cond: Condvar,
}

impl World {
    fn lock(&self) -> Result<MutexGuard<'_, State>, NetError> {
        self.state.lock().map_err(|_| NetError::Internal("poisoned mutex"))
    }
}

/// Deterministic in-memory network (host tests and contract validation; not a performance model).
#[derive(Clone)]
pub struct FakeNet {
    world: Arc<World>,
}

impl Default for FakeNet {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeNet {
    pub fn new() -> Self {
        Self {
            world: Arc::new(World { state: Mutex::new(State::default()), cond: Condvar::new() }),
        }
    }

    /// Runs `f` under the lock and wakes every waiter (an event may have been raised).
    fn with<T>(world: &World, f: impl FnOnce(&mut State) -> T) -> Result<T, NetError> {
        let mut s = world.lock()?;
        let out = f(&mut s);
        drop(s);
        world.cond.notify_all();
        Ok(out)
    }
}

impl Net for FakeNet {
    type Udp = FakeUdpSocket;
    type Listener = FakeTcpListener;
    type Stream = FakeTcpStream;

    fn udp_bind(&mut self, mut local: NetSocketAddrV4) -> Result<Self::Udp, NetError> {
        let handle = Self::with(&self.world, |s| {
            if local.port == 0 {
                local.port = s.ephemeral();
            }
            let handle = s.handle();
            s.udp_binds.entry(local).or_default().push(handle);
            s.udp_rx.insert(handle, VecDeque::new());
            handle
        })?;
        Ok(FakeUdpSocket { world: Arc::clone(&self.world), local, handle })
    }

    fn tcp_listen(
        &mut self,
        mut local: NetSocketAddrV4,
        _backlog: usize,
    ) -> Result<Self::Listener, NetError> {
        let handle = Self::with(&self.world, |s| {
            if local.port == 0 {
                local.port = s.ephemeral();
            }
            if s.listeners.contains_key(&local) {
                return Err(NetError::AddrInUse);
            }
            let handle = s.handle();
            s.listeners.insert(local, handle);
            s.backlog.insert(handle, VecDeque::new());
            Ok(handle)
        })??;
        Ok(FakeTcpListener { world: Arc::clone(&self.world), local, handle, closed: false })
    }

    fn tcp_connect(&mut self, remote: NetSocketAddrV4) -> Result<Self::Stream, NetError> {
        let handle = Self::with(&self.world, |s| {
            let lid = *s.listeners.get(&remote).ok_or(NetError::InvalidInput("no listener"))?;
            let client = s.handle();
            let server = s.handle();
            let pipe = |peer| Pipe { rx: VecDeque::new(), peer, peer_closed: false, closed: false };
            s.pipes.insert(client, pipe(server));
            s.pipes.insert(server, pipe(client));
            if let Some(q) = s.backlog.get_mut(&lid) {
                q.push_back(server);
            }
            s.raise(event::ACCEPTED, lid);
            s.raise(event::CONNECTED, client);
            Ok(client)
        })??;
        Ok(FakeTcpStream { world: Arc::clone(&self.world), handle })
    }

    fn next_event(&mut self) -> Option<Event> {
        self.world.lock().ok()?.events.pop_front()
    }

    fn wait(&mut self) -> Result<(), NetError> {
        let mut s = self.world.lock()?;
        while s.events.is_empty() {
            s = self.world.cond.wait(s).map_err(|_| NetError::Internal("poisoned mutex"))?;
        }
        Ok(())
    }

    fn wait_for<F: FnMut(&Event) -> bool>(&mut self, mut want: F) -> Result<Event, NetError> {
        let mut s = self.world.lock()?;
        loop {
            if let Some(pos) = s.events.iter().position(&mut want) {
                if let Some(e) = s.events.remove(pos) {
                    return Ok(e);
                }
            }
            s = self.world.cond.wait(s).map_err(|_| NetError::Internal("poisoned mutex"))?;
        }
    }
}

pub struct FakeUdpSocket {
    world: Arc<World>,
    local: NetSocketAddrV4,
    handle: u32,
}

impl UdpSocket for FakeUdpSocket {
    fn handle(&self) -> u32 {
        self.handle
    }

    fn local_addr(&self) -> NetSocketAddrV4 {
        self.local
    }

    fn send_to(&mut self, buf: &[u8], remote: NetSocketAddrV4) -> Result<usize, NetError> {
        validate_udp_payload_len(buf.len())?;
        let from = self.local;
        FakeNet::with(&self.world, |s| {
            let targets = s
                .udp_binds
                .get(&remote)
                .cloned()
                .ok_or(NetError::InvalidInput("udp destination not bound"))?;
            // Broadcast semantics (host-first): every socket bound to `remote` receives.
            for h in targets {
                let was_empty = match s.udp_rx.get_mut(&h) {
                    Some(q) => {
                        let empty = q.is_empty();
                        q.push_back((buf.to_vec(), from));
                        empty
                    }
                    None => false,
                };
                if was_empty {
                    s.raise(event::READABLE, h);
                }
            }
            Ok(buf.len())
        })?
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> Result<(usize, NetSocketAddrV4), NetError> {
        let mut s = self.world.lock()?;
        let q = s.udp_rx.get_mut(&self.handle).ok_or(NetError::InvalidInput("udp not bound"))?;
        match q.pop_front() {
            Some((payload, from)) => {
                if payload.len() > buf.len() {
                    return Err(NetError::NoBufs);
                }
                buf[..payload.len()].copy_from_slice(&payload);
                Ok((payload.len(), from))
            }
            None => Err(NetError::WouldBlock),
        }
    }
}

impl Drop for FakeUdpSocket {
    fn drop(&mut self) {
        let (local, handle) = (self.local, self.handle);
        let _ = FakeNet::with(&self.world, |s| {
            if let Some(binds) = s.udp_binds.get_mut(&local) {
                binds.retain(|h| *h != handle);
            }
            s.udp_rx.remove(&handle);
            s.forget(handle);
        });
    }
}

pub struct FakeTcpListener {
    world: Arc<World>,
    local: NetSocketAddrV4,
    handle: u32,
    closed: bool,
}

impl TcpListener for FakeTcpListener {
    type Stream = FakeTcpStream;

    fn handle(&self) -> u32 {
        self.handle
    }

    fn local_addr(&self) -> NetSocketAddrV4 {
        self.local
    }

    fn accept(&mut self) -> Result<Self::Stream, NetError> {
        if self.closed {
            return Err(NetError::Disconnected);
        }
        let mut s = self.world.lock()?;
        let q =
            s.backlog.get_mut(&self.handle).ok_or(NetError::InvalidInput("listener missing"))?;
        match q.pop_front() {
            Some(handle) => Ok(FakeTcpStream { world: Arc::clone(&self.world), handle }),
            None => Err(NetError::WouldBlock),
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let (local, handle) = (self.local, self.handle);
        let _ = FakeNet::with(&self.world, |s| {
            s.listeners.remove(&local);
            // Connections nobody accepted end with the listener: their clients see `CLOSED`.
            for server in s.backlog.remove(&handle).unwrap_or_default() {
                if let Some(client) = s.pipes.remove(&server).map(|p| p.peer) {
                    if let Some(p) = s.pipes.get_mut(&client) {
                        p.peer_closed = true;
                        s.raise(event::CLOSED, client);
                    }
                }
            }
            s.raise(event::CLOSED, handle);
        });
    }
}

impl Drop for FakeTcpListener {
    fn drop(&mut self) {
        self.close();
        let handle = self.handle;
        let _ = FakeNet::with(&self.world, |s| s.forget(handle));
    }
}

pub struct FakeTcpStream {
    world: Arc<World>,
    handle: u32,
}

impl TcpStream for FakeTcpStream {
    fn handle(&self) -> u32 {
        self.handle
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        let mut s = self.world.lock()?;
        let pipe = s.pipes.get_mut(&self.handle).ok_or(NetError::NotConnected)?;
        if pipe.closed {
            return Err(NetError::Disconnected);
        }
        if pipe.rx.is_empty() {
            return Err(if pipe.peer_closed {
                NetError::Disconnected
            } else {
                NetError::WouldBlock
            });
        }
        let n = buf.len().min(pipe.rx.len());
        for (dst, src) in buf.iter_mut().zip(pipe.rx.drain(..n)) {
            *dst = src;
        }
        Ok(n)
    }

    fn write(&mut self, buf: &[u8]) -> Result<usize, NetError> {
        validate_tcp_write_len(buf.len())?;
        let handle = self.handle;
        FakeNet::with(&self.world, |s| {
            let (peer, open) = match s.pipes.get(&handle) {
                Some(p) => (p.peer, !p.closed && !p.peer_closed),
                None => return Err(NetError::NotConnected),
            };
            if !open {
                return Err(NetError::Disconnected);
            }
            let was_empty = match s.pipes.get_mut(&peer) {
                Some(p) => {
                    let empty = p.rx.is_empty();
                    p.rx.extend(buf.iter().copied());
                    empty
                }
                None => return Err(NetError::Disconnected),
            };
            if was_empty && !buf.is_empty() {
                s.raise(event::READABLE, peer);
            }
            Ok(buf.len())
        })?
    }

    fn close(&mut self) {
        let handle = self.handle;
        let _ = FakeNet::with(&self.world, |s| {
            let peer = match s.pipes.get_mut(&handle) {
                Some(p) if !p.closed => {
                    p.closed = true;
                    p.peer
                }
                _ => return,
            };
            s.forget(handle);
            if let Some(p) = s.pipes.get_mut(&peer) {
                p.peer_closed = true;
                s.raise(event::CLOSED, peer);
            }
        });
    }
}

impl Drop for FakeTcpStream {
    fn drop(&mut self) {
        self.close();
        let handle = self.handle;
        let _ = FakeNet::with(&self.world, |s| {
            s.pipes.remove(&handle);
            s.forget(handle);
        });
    }
}

/// Convenience address helper for tests.
pub fn loopback(port: u16) -> NetSocketAddrV4 {
    NetSocketAddrV4 { ip: NetIpAddrV4([127, 0, 0, 1]), port }
}
