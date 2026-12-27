// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's data plane over THE socket client library (socket contract v2,
//! RFC-0105 §2, RFC-0128 D2.1c): one netstackd session on the declared `NET_EVENTS` pair; the
//! interface's address (`IF_INFO`, then its `ADDR` edges); the discovery socket UDP
//! `0.0.0.0:37020` joined to 239.42.0.1 (`UDP_JOIN`); the ONE session socket UDP
//! `0.0.0.0:34567` every QUIC-v2 session shares (demultiplexed by connection id). Nothing here
//! waits: the loop's drained hook takes the queued events (`take_wakes`), reads what the
//! sockets hold, and asks `park` whether it may sleep. UDP raises no `WRITABLE`: a full TX ring
//! drops the datagram and the transport's recovery repairs it.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the event rules in `net_rules` (host); QEMU: `dsoftbusd: discovery up (group
//!   239.42.0.1:37020)`
//! ADR: docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md

use nexus_ipc::service_loop::AfterDrain;
use nexus_net::client::{Session, Udp};
use nexus_net::layout::{event, SESSION_SOCK};
use nexus_net::wire::WireAddr;
use nexus_service_topology::slots::dsoftbusd as topo;

use super::net_rules::{self, Wake};
use super::observability::{line, trace};

pub(crate) const DISCOVERY_PORT: u16 = 37_020;
pub(crate) const SESSION_PORT: u16 = 34_567;
pub(crate) const GROUP: [u8; 4] = [239, 42, 0, 1];
/// Datagrams taken per socket per pass; more waiting = the hook asks for another pass.
pub(crate) const DRAIN_PER_PASS: usize = 64;
/// Discovery rings: 8 KiB (a burst of announces).
const DISCOVERY_RING_LOG2: u8 = 13;
/// Session rings: 128 KiB each way (a full 64 KiB cwnd of datagrams plus headers).
const SESSION_RING_LOG2: u8 = 17;
/// The netstackd session number dsoftbusd chooses (one session per process).
const SESSION_NUMBER: u32 = 0;

/// The bus lives on the cable: over the radio no group is joined and nobody unasked is heard
/// (RFC-0137), whichever interface leads.
const CABLE: u8 = 0;

/// What the queued events asked for.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Wakes {
    pub(crate) address: bool,
    pub(crate) discovery: bool,
    pub(crate) session: bool,
}

/// How the interface's address moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddrChange {
    Unchanged,
    Up([u8; 4]),
    Moved([u8; 4]),
    Lost,
}

/// The netstackd session and the bus's two sockets.
pub(crate) struct Net {
    session: Option<Session>,
    discovery: Option<Udp>,
    sessions: Option<Udp>,
    mac: Option<[u8; 6]>,
    addr: Option<[u8; 4]>,
}

impl Net {
    /// Opens the session on the declared pairs (provisioned before the task runs) and reads
    /// the interface once. A refused `OPEN` leaves the bus without a data plane (the local API
    /// still answers; every remote call fails).
    pub(crate) fn open() -> Self {
        trace("dsoftbusd: entry");
        let mut session = match Session::open(
            topo::NETSTACKD.send,
            topo::REPLY,
            topo::NET_EVENTS,
            SESSION_NUMBER,
        ) {
            Ok(s) => Some(s),
            Err(_) => {
                line("dsoftbusd: netstackd session refused (no data plane)");
                None
            }
        };
        let mac = session.as_mut().and_then(|s| s.if_info_of(CABLE).ok()).map(|info| info.mac);
        Self { session, discovery: None, sessions: None, mac, addr: None }
    }

    pub(crate) fn mac(&self) -> Option<[u8; 6]> {
        self.mac
    }

    /// The sockets are bound (the bus can discover and carry sessions).
    pub(crate) fn is_bound(&self) -> bool {
        self.discovery.is_some() && self.sessions.is_some()
    }

    /// Reads the address level again (stale `ADDR` edges go first, so a change after the read
    /// stays queued).
    pub(crate) fn refresh_address(&mut self) -> AddrChange {
        let Some(s) = self.session.as_mut() else { return AddrChange::Unchanged };
        s.discard(|e| e.sock == SESSION_SOCK && e.kind == event::ADDR);
        let Ok(info) = s.if_info_of(CABLE) else { return AddrChange::Unchanged };
        if self.mac.is_none() {
            self.mac = Some(info.mac);
        }
        let change = match (self.addr, info.configured()) {
            (None, Some(ip)) => AddrChange::Up(ip),
            (Some(old), Some(ip)) if old != ip => AddrChange::Moved(ip),
            (Some(_), None) => AddrChange::Lost,
            _ => AddrChange::Unchanged,
        };
        self.addr = info.configured();
        change
    }

    /// Binds the discovery socket, joins the group, binds the session socket. `true` once both
    /// stand; the first time it prints `discovery up`.
    pub(crate) fn bind(&mut self) -> bool {
        if self.is_bound() {
            return true;
        }
        let Some(s) = self.session.as_mut() else { return false };
        if self.discovery.is_none() {
            let at = WireAddr { ip: [0; 4], port: DISCOVERY_PORT };
            match s.udp_bind(at, DISCOVERY_RING_LOG2, DISCOVERY_RING_LOG2) {
                Ok(u) => {
                    if s.udp_join(u.handle(), GROUP).is_err() {
                        line("dsoftbusd: discovery join refused (group 239.42.0.1)");
                        let _ = s.close(u.handle());
                        return false;
                    }
                    self.discovery = Some(u);
                }
                Err(_) => {
                    line("dsoftbusd: discovery bind refused (port 37020)");
                    return false;
                }
            }
        }
        if self.sessions.is_none() {
            let at = WireAddr { ip: [0; 4], port: SESSION_PORT };
            match s.udp_bind(at, SESSION_RING_LOG2, SESSION_RING_LOG2) {
                Ok(u) => self.sessions = Some(u),
                Err(_) => {
                    line("dsoftbusd: session bind refused (port 34567)");
                    return false;
                }
            }
        }
        trace("dsoftbusd: discovery up (group 239.42.0.1:37020)");
        true
    }

    /// Every queued event, classified (first thing of the drained hook). A lost view of the
    /// events (`rescan`) asks for everything; netstackd ending the session drops the plane.
    pub(crate) fn take_wakes(&mut self) -> Wakes {
        let mut wakes = Wakes::default();
        let disc = self.discovery.as_ref().map(Udp::handle);
        let sess = self.sessions.as_ref().map(Udp::handle);
        let Some(s) = self.session.as_mut() else { return wakes };
        s.disarm();
        let mut ended = false;
        while let Ok(Some(e)) = s.next_event() {
            match net_rules::classify(&e, disc, sess) {
                Wake::Address => wakes.address = true,
                Wake::Discovery => wakes.discovery = true,
                Wake::Session => wakes.session = true,
                Wake::SessionEnded => ended = true,
                Wake::Other => {}
            }
        }
        if s.take_rescan() {
            wakes = Wakes { address: true, discovery: true, session: true };
        }
        if ended {
            line("dsoftbusd: netstackd ended the session (no data plane)");
            self.drop_plane();
            return Wakes::default();
        }
        wakes
    }

    /// The next datagram of the discovery socket that fits `out`: `(from, len)`.
    pub(crate) fn recv_discovery(&mut self, out: &mut [u8]) -> Option<(WireAddr, usize)> {
        let s = self.session.as_ref()?;
        recv_fitting(s, self.discovery.as_mut()?, out)
    }

    /// The next datagram of the session socket that fits `out`.
    pub(crate) fn recv_session(&mut self, out: &mut [u8]) -> Option<(WireAddr, usize)> {
        let s = self.session.as_ref()?;
        recv_fitting(s, self.sessions.as_mut()?, out)
    }

    /// One announce to the group (never unicast, D2.1c).
    pub(crate) fn send_announce(&mut self, payload: &[u8]) -> bool {
        let to = WireAddr { ip: GROUP, port: DISCOVERY_PORT };
        self.send(true, to, payload)
    }

    /// One session datagram to `to`.
    pub(crate) fn send_datagram(&mut self, to: WireAddr, payload: &[u8]) -> bool {
        self.send(false, to, payload)
    }

    fn send(&mut self, discovery: bool, to: WireAddr, payload: &[u8]) -> bool {
        if !net_rules::is_valid_udp_payload_len(payload.len()) {
            return false;
        }
        let Some(s) = self.session.as_ref() else { return false };
        let sock = if discovery { self.discovery.as_mut() } else { self.sessions.as_mut() };
        sock.is_some_and(|u| s.send_to(u, to, payload).is_ok())
    }

    /// Last thing of the drained hook: park only on an armed, empty event ring.
    pub(crate) fn park(&mut self) -> AfterDrain {
        let Some(s) = self.session.as_mut() else { return AfterDrain::Park };
        match s.arm_park() {
            Ok(true) => AfterDrain::Park,
            Ok(false) => AfterDrain::Again,
            Err(_) => {
                line("dsoftbusd: event ring broken (no data plane)");
                self.drop_plane();
                AfterDrain::Park
            }
        }
    }

    fn drop_plane(&mut self) {
        self.discovery = None;
        self.sessions = None;
        self.session = None;
        self.addr = None;
    }
}

/// Takes datagrams until one fits `out` (a longer one is not the bus's and is dropped).
fn recv_fitting(s: &Session, u: &mut Udp, out: &mut [u8]) -> Option<(WireAddr, usize)> {
    for _ in 0..DRAIN_PER_PASS {
        match s.recv_from(u, out) {
            Ok(Some(d)) if d.len <= out.len() => return Some((d.from, d.len)),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return None,
        }
    }
    None
}
