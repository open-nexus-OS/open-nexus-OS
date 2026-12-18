// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer` — the desk side's sockets (TASK-0331 P1). Three std UDP sockets: the
//! session socket bound to the LAN interface's address and the announced port (the board matches
//! address AND announced port), the discovery socket on the group, and the stranger's own socket.
//! Announces leave from the session socket: a socket bound to an interface's address sends
//! multicast through that interface, so a desk with several interfaces needs no interface
//! option. One reader thread per socket posts datagrams to the node's one queue — the node
//! sleeps until a datagram or its next deadline, it never polls.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (the lab range), `tests.rs` (two nodes over loopback sockets)

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use dsoftbus_core::transport::MAX_DATAGRAM;

use crate::error::{ExitClass, NxError};

/// The bus's discovery group and port (RFC-0128 §4).
pub(crate) const GROUP: Ipv4Addr = Ipv4Addr::new(239, 42, 0, 1);
pub(crate) const DISCOVERY_PORT: u16 = 37_020;
/// The bus's session port (RFC-0128 §3): the one a device's network profile reaches.
pub(crate) const SESSION_PORT: u16 = 34_567;
/// How often a reader thread looks at the stop flag.
const READER_TICK: Duration = Duration::from_millis(250);

/// An IPv4 range `a.b.c.d/n`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cidr {
    base: u32,
    bits: u8,
}

impl Cidr {
    /// Parses `a.b.c.d/n` (n ≤ 32); the host bits are cleared.
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let (addr, bits) = raw.trim().split_once('/')?;
        let (addr, bits) = (addr.parse::<Ipv4Addr>().ok()?, bits.parse::<u8>().ok()?);
        if bits > 32 {
            return None;
        }
        Some(Self { base: u32::from(addr) & Self::mask(bits), bits })
    }

    const fn mask(bits: u8) -> u32 {
        if bits == 0 {
            0
        } else {
            u32::MAX << (32 - bits)
        }
    }

    pub(crate) fn contains(self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & Self::mask(self.bits) == self.base
    }

    fn within(self, outer: Self) -> bool {
        self.bits >= outer.bits && outer.contains(Ipv4Addr::from(self.base))
    }

    /// Inside 10/8, 172.16/12 or 192.168/16 — the only ranges a lab row may name (the same rule
    /// the policy's overlay loader enforces at build time).
    pub(crate) fn is_private(self) -> bool {
        [(10 << 24, 8), (172 << 24 | 16 << 16, 12), (192 << 24 | 168 << 16, 16)]
            .into_iter()
            .any(|(base, bits)| self.within(Self { base, bits }))
    }

    /// An address of the range the kernel can route toward (never sent to).
    fn probe(self) -> Ipv4Addr {
        Ipv4Addr::from(self.base | 1)
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", Ipv4Addr::from(self.base), self.bits)
    }
}

/// Which link the sockets are on (the summary's `link`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkKind {
    Lan,
    /// Two nodes of one process (the host tests); never a two-device proof.
    #[cfg(test)]
    Loopback,
}

/// Where a datagram arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Discovery,
    Session,
    Stranger,
}

/// One received datagram.
pub(crate) struct Datagram {
    pub(crate) source: Source,
    pub(crate) from: SocketAddrV4,
    pub(crate) bytes: Vec<u8>,
}

/// The node's sockets and the queue their readers feed.
pub(crate) struct Io {
    session: UdpSocket,
    stranger: UdpSocket,
    /// Where announces go: the group, or (loopback) the other node's discovery socket.
    announce_to: SocketAddrV4,
    /// The session port this node announces.
    pub(crate) port: u16,
    pub(crate) link: LinkKind,
    pub(crate) rx: Receiver<Datagram>,
    stop: Arc<AtomicBool>,
}

fn io_err(what: &str, e: std::io::Error) -> NxError {
    NxError::new(ExitClass::DelegateFailure, format!("lab peer: {what}: {e}"))
}

fn v4(addr: SocketAddr) -> Option<SocketAddrV4> {
    match addr {
        SocketAddr::V4(a) => Some(a),
        SocketAddr::V6(_) => None,
    }
}

fn reader(sock: UdpSocket, source: Source, tx: Sender<Datagram>, stop: Arc<AtomicBool>) {
    // One byte more than the largest datagram: an oversize one is seen as oversize and refused
    // by the core, not silently cut to a valid length.
    let mut buf = [0u8; MAX_DATAGRAM + 1];
    while !stop.load(Ordering::Relaxed) {
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        let Some(from) = v4(from) else { continue };
        if tx.send(Datagram { source, from, bytes: buf[..n].to_vec() }).is_err() {
            return;
        }
    }
}

/// The address of this host's interface toward `range`: the kernel's source address for a
/// destination inside it (a UDP `connect` sends nothing).
pub(crate) fn lan_address(range: Cidr) -> Result<Ipv4Addr, NxError> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| io_err("probe", e))?;
    probe.connect((range.probe(), DISCOVERY_PORT)).map_err(|e| {
        NxError::new(ExitClass::ValidationReject, format!("lab peer: no route into {range}: {e}"))
    })?;
    match probe.local_addr().map_err(|e| io_err("probe", e))?.ip() {
        IpAddr::V4(ip) if range.contains(ip) => Ok(ip),
        _ => Err(NxError::new(
            ExitClass::ValidationReject,
            format!("lab peer: this host has no address inside {range} (pass --addr)"),
        )),
    }
}

/// A socket on the discovery group, joined on the interface that owns `on`.
pub(crate) fn group_socket(on: Ipv4Addr) -> Result<UdpSocket, NxError> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT))
        .map_err(|e| io_err("bind the discovery port", e))?;
    sock.join_multicast_v4(&GROUP, &on).map_err(|e| io_err("join the discovery group", e))?;
    Ok(sock)
}

impl Io {
    /// The sockets of a run on the LAN interface that owns `addr`.
    pub(crate) fn lan(addr: Ipv4Addr) -> Result<Self, NxError> {
        let session = UdpSocket::bind((addr, SESSION_PORT))
            .map_err(|e| io_err("bind the session port", e))?;
        let stranger = UdpSocket::bind((addr, 0)).map_err(|e| io_err("bind", e))?;
        let discovery = group_socket(addr)?;
        // Our own announces need not come back.
        let _ = session.set_multicast_loop_v4(false);
        let _ = stranger.set_multicast_loop_v4(false);
        let to = SocketAddrV4::new(GROUP, DISCOVERY_PORT);
        Self::start(session, discovery, stranger, to, SESSION_PORT, LinkKind::Lan)
    }

    /// Two nodes of one process over loopback sockets: each announces to the other's discovery
    /// socket (no group, ephemeral ports).
    #[cfg(test)]
    pub(crate) fn loopback_pair() -> (Self, Self) {
        let lo = Ipv4Addr::LOCALHOST;
        let sock = || UdpSocket::bind((lo, 0)).expect("loopback socket");
        let at = |s: &UdpSocket| v4(s.local_addr().expect("local address")).expect("ipv4");
        let (sa, da, xa, sb, db, xb) = (sock(), sock(), sock(), sock(), sock(), sock());
        let (to_a, to_b, pa, pb) = (at(&da), at(&db), at(&sa).port(), at(&sb).port());
        let a = Self::start(sa, da, xa, to_b, pa, LinkKind::Loopback).expect("node a");
        let b = Self::start(sb, db, xb, to_a, pb, LinkKind::Loopback).expect("node b");
        (a, b)
    }

    fn start(
        session: UdpSocket,
        discovery: UdpSocket,
        stranger: UdpSocket,
        announce_to: SocketAddrV4,
        port: u16,
        link: LinkKind,
    ) -> Result<Self, NxError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let spawn = |sock: &UdpSocket, source| -> Result<(), NxError> {
            let sock = sock.try_clone().map_err(|e| io_err("clone a socket", e))?;
            sock.set_read_timeout(Some(READER_TICK)).map_err(|e| io_err("socket timeout", e))?;
            let (tx, stop) = (tx.clone(), stop.clone());
            std::thread::spawn(move || reader(sock, source, tx, stop));
            Ok(())
        };
        spawn(&discovery, Source::Discovery)?;
        spawn(&session, Source::Session)?;
        spawn(&stranger, Source::Stranger)?;
        Ok(Self { session, stranger, announce_to, port, link, rx, stop })
    }

    /// One announce of this node (from the session socket's address).
    pub(crate) fn send_announce(&self, packet: &[u8]) {
        let _ = self.session.send_to(packet, self.announce_to);
    }

    /// One session datagram to `to`.
    pub(crate) fn send_session(&self, to: SocketAddrV4, datagram: &[u8]) {
        let _ = self.session.send_to(datagram, to);
    }

    /// The stranger's announce (from its own socket, same address).
    pub(crate) fn stranger_announce(&self, packet: &[u8]) -> bool {
        self.stranger.send_to(packet, self.announce_to).is_ok()
    }

    /// One datagram of the stranger to `to`.
    pub(crate) fn stranger_send(&self, to: SocketAddrV4, datagram: &[u8]) -> bool {
        self.stranger.send_to(datagram, to).is_ok()
    }

    /// The port the stranger's socket is bound to.
    pub(crate) fn stranger_port(&self) -> u16 {
        self.stranger.local_addr().map_or(0, |a| a.port())
    }

    /// `true` while announces go to the group only.
    pub(crate) fn announces_to_group(&self) -> bool {
        *self.announce_to.ip() == GROUP
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_knows_what_it_contains() {
        let r = Cidr::parse("192.168.7.42/24").expect("parses");
        assert_eq!(r.to_string(), "192.168.7.0/24");
        assert!(r.contains(Ipv4Addr::new(192, 168, 7, 200)));
        assert!(!r.contains(Ipv4Addr::new(192, 168, 8, 1)));
        assert!(r.is_private());
        assert!(Cidr::parse("10.0.0.0/8").is_some_and(Cidr::is_private));
        assert!(Cidr::parse("172.20.3.0/24").is_some_and(Cidr::is_private));
    }

    #[test]
    fn test_reject_lab_cidr_not_private() {
        for raw in ["8.8.8.0/24", "172.32.0.0/16", "192.169.0.0/16", "0.0.0.0/0", "10.0.0.0/7"] {
            assert!(!Cidr::parse(raw).expect("parses").is_private(), "{raw}");
        }
        for raw in ["10.0.0.0", "10.0.0.0/33", "ten/8", "10.0.0/8", ""] {
            assert!(Cidr::parse(raw).is_none(), "{raw}");
        }
    }
}
