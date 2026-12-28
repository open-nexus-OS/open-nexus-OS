// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the network stack engine (RFC-0105 §1/§2, RFC-0137, ADR of TASK-0375): up to
//! [`MAX_NICS`] library interfaces over device rings (`phy_ring`, in place) and `lo`
//! (`phy_loop`, medium-ip, MTU 4096, `127.0.0.1/8` plus every NIC's own address) — each with
//! ONE socket set (`tcp::Sockets`; UDP, ICMP and DHCP sockets enter it as its `Other` kinds),
//! and each NIC with its own address unit and name servers ([`Port`]). netstackd keeps no library call
//! outside this module tree: it opens sockets here, runs [`Engine::turn`] once per wake, arms
//! the timer with [`Engine::next_deadline_ns`] and parks after [`Engine::sleep_arm`].
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (mock driver ↔ engine ↔ client windows: TCP over the NIC
//!   and over `lo`, UDP, ping, DHCP and the static profile, the copy counters, two NICs)
//!
//! INVARIANTS:
//! - The target picks the interface when a socket is made (`engine/route.rs`) and a socket
//!   never changes it; a UDP record picks it by its own destination. No frame leaves by a NIC
//!   that does not own its source address.
//! - A listener has backlog places in `lo` and in the NICs that take inbound connections.
//! - A turn is bounded: inputs (client words, UDP records, pings) → at most [`MAX_ROUNDS`] poll
//!   rounds (each round's ingress capped by the devices) → outputs (heads, leases, records,
//!   events, buffers back to the driver). It reports what moved; nothing moved = park.
//! - No periodic timer: the only clock is the `now_ns` a turn is given, the only deadline
//!   `next_deadline_ns` = the library's `poll_at` over all interfaces and the pings' give-ups.
//!   A parked DHCP unit is not in its NIC's set: it adds nothing to that deadline.
//! - The engine never acts on the link word: the caller's configuration role resumes and parks
//!   the DHCP units (`engine/device.rs`) and names the default ([`Routes`]).
//! - No TCP socket leaves `tcp::Sockets` (by value or `&mut`); no client value reaches the
//!   library unclamped (`tcp`/`window` clamp, `records::pop` validates).
//! - The multicast groups of a NIC that takes inbound traffic are exactly the UDP table's groups
//!   (`udp_join` joins a new one, `udp_close` leaves an emptied one, a first `ATTACH` joins every
//!   held one); any other NIC is in none.

use alloc::vec::Vec;

use nexus_net::layout::{EPHEMERAL_FIRST, EPHEMERAL_PORTS};
use nexus_net::wire::WireAddr;
use smoltcp::iface::{Config, Interface};
use smoltcp::socket::tcp as lib_tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{
    HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint, Ipv4Address,
};

mod device;
mod names;
mod resolve;
mod route;

pub use names::{addr_words, EngineError, EngineEvent, NicId, Progress, TcpRef, Which};
pub(crate) use route::RouteMap;
pub use route::Routes;

use crate::copies::Copies;
use crate::dhcp::{AddrChange, Dhcp, LOOPBACK};
use crate::dns::Resolver;
use crate::icmp::{PingError, Pings};
use crate::phy_loop::PhyLoop;
use crate::phy_ring::{PhyCounters, PhyRing};
use crate::store::{SharedObject, TcpObject};
use crate::tcp::{Sockets, TcpCounters, TcpId, TcpOptions};
use crate::udp::{JoinError, UdpError, UdpId, UdpKind, UdpTable};

/// Poll rounds of one turn at most.
pub const MAX_ROUNDS: u32 = 8;

/// The device interfaces the engine holds (RFC-0137).
pub const MAX_NICS: usize = 2;
/// Every interface's socket set: the NICs', then `lo`'s.
pub(crate) const SETS: usize = MAX_NICS + 1;

// `lo` carries 127.0.0.1 and every NIC's own address.
const _: () = assert!(smoltcp::config::IFACE_MAX_ADDR_COUNT > MAX_NICS);

struct Nic {
    iface: Interface,
    phy: Option<PhyRing>,
}

/// What one NIC has for itself: its library interface and device, its address, its names.
#[derive(Default)]
struct Port {
    nic: Option<Nic>,
    dhcp: Dhcp,
    resolver: Resolver,
    pending_addr: Option<AddrChange>,
}

/// The stack: the interfaces, their sockets and addresses, the pings, the counters.
pub struct Engine {
    sets: [Sockets; SETS],
    ports: [Port; MAX_NICS],
    /// The NICs that take inbound connections and datagrams nobody here asked for.
    inbound: [bool; MAX_NICS],
    routes: Routes,
    lo_iface: Interface,
    lo: PhyLoop,
    udp: UdpTable,
    pings: Pings,
    copies: Copies,
    states: [Vec<(TcpId, lib_tcp::State)>; SETS],
    next_ns: Option<u64>,
    port: u16,
    seed: u64,
}

fn instant(ns: u64) -> Instant {
    Instant::from_micros(i64::try_from(ns / 1000).unwrap_or(i64::MAX))
}

fn ip(addr: [u8; 4]) -> IpAddress {
    IpAddress::Ipv4(Ipv4Address::from(addr))
}

/// The traffic counters whose change is progress.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Traffic {
    rx: u64,
    tx: u64,
    lo: u64,
    bytes: u64,
}

impl Engine {
    /// The engine with `lo` up and no device; `seed` feeds the library's ISNs and ports.
    /// `inbound` names the NICs others may open connections over; on every other one only
    /// answers come in (RFC-0137: a new medium starts closed).
    pub fn new(seed: u64, inbound: &[NicId]) -> Self {
        let mut lo = PhyLoop::new();
        let mut cfg = Config::new(HardwareAddress::Ip);
        cfg.random_seed = seed;
        let mut lo_iface = Interface::new(cfg, &mut lo, Instant::ZERO);
        lo_iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(ip(LOOPBACK), 8));
        });
        Self {
            sets: core::array::from_fn(|_| Sockets::new()),
            ports: core::array::from_fn(|_| Port::default()),
            inbound: core::array::from_fn(|i| inbound.iter().any(|n| n.idx() == i)),
            routes: Routes::default(),
            lo_iface,
            lo,
            udp: UdpTable::new(),
            pings: Pings::default(),
            copies: Copies::default(),
            states: core::array::from_fn(|_| Vec::new()),
            next_ns: Some(0),
            port: (seed % u64::from(EPHEMERAL_PORTS)) as u16,
            seed,
        }
    }

    /// `TCP_CONNECT` over `obj` to `remote`, from an ephemeral port.
    pub fn tcp_connect(
        &mut self,
        obj: TcpObject,
        remote: WireAddr,
        opts: TcpOptions,
    ) -> Result<TcpRef, EngineError> {
        let which = self.target(remote.ip);
        self.port = (self.port + 1) % EPHEMERAL_PORTS;
        let local = IpListenEndpoint { addr: None, port: EPHEMERAL_FIRST + self.port };
        let to = IpEndpoint::new(ip(remote.ip), remote.port);
        let Self { sets, lo_iface, ports, .. } = self;
        let cx = match which {
            Which::Lo => lo_iface.context(),
            Which::Nic(n) => {
                ports[n.idx()].nic.as_mut().ok_or(EngineError::NoDevice)?.iface.context()
            }
        };
        let id = sets[which.idx()].connect(cx, obj, to, local, opts).map_err(EngineError::Open)?;
        self.track(TcpRef { which, id })
    }

    /// One backlog place of a `TCP_LISTEN` on `local`, in `which` (see [`Self::listen_ifaces`]).
    pub fn tcp_listen(
        &mut self,
        obj: TcpObject,
        local: WireAddr,
        which: Which,
        opts: TcpOptions,
    ) -> Result<TcpRef, EngineError> {
        let addr = (local.ip != [0; 4]).then(|| ip(local.ip));
        let at = IpListenEndpoint { addr, port: local.port };
        let id = self.sets[which.idx()].listen(obj, at, opts).map_err(EngineError::Open)?;
        self.track(TcpRef { which, id })
    }

    fn track(&mut self, sock: TcpRef) -> Result<TcpRef, EngineError> {
        let state = self.sets[sock.which.idx()].state(sock.id).unwrap_or(lib_tcp::State::Closed);
        self.states[sock.which.idx()].push((sock.id, state));
        Ok(sock)
    }

    /// A TCP socket's local and peer address (`None` until the library holds both).
    pub fn tcp_endpoints(&self, sock: TcpRef) -> Option<(WireAddr, WireAddr)> {
        self.sets[sock.which.idx()].endpoints(sock.id)
    }

    /// The library's state of a TCP socket.
    pub fn tcp_state(&self, sock: TcpRef) -> Option<lib_tcp::State> {
        self.sets[sock.which.idx()].state(sock.id)
    }

    /// A TCP socket's object (capability for the client, header).
    pub fn tcp_object(&self, sock: TcpRef) -> Option<&TcpObject> {
        self.sets[sock.which.idx()].object(sock.id)
    }

    /// `SHUTDOWN`: the committed bytes, then FIN.
    pub fn tcp_shutdown(&mut self, sock: TcpRef) -> bool {
        self.sets[sock.which.idx()].shutdown(sock.id)
    }

    /// A reset; the object stays until close.
    pub fn tcp_abort(&mut self, sock: TcpRef) -> bool {
        self.sets[sock.which.idx()].abort(sock.id)
    }

    /// `CLOSE`: the socket, then its object. The ref may name another socket afterwards.
    pub fn tcp_close(&mut self, sock: TcpRef) -> bool {
        self.states[sock.which.idx()].retain(|(id, _)| *id != sock.id);
        self.sets[sock.which.idx()].close(sock.id)
    }

    /// Every table's TCP byte counters, summed.
    pub fn tcp_counters(&self) -> TcpCounters {
        self.sets.iter().map(Sockets::counters).fold(TcpCounters::default(), |a, b| TcpCounters {
            rx_bytes: a.rx_bytes.wrapping_add(b.rx_bytes),
            tx_bytes: a.tx_bytes.wrapping_add(b.tx_bytes),
            tx_moved: a.tx_moved.wrapping_add(b.tx_moved),
            tx_dropped: a.tx_dropped.wrapping_add(b.tx_dropped),
            geometry: a.geometry.wrapping_add(b.geometry),
        })
    }

    /// `UDP_BIND` on `local` with rings of `2^rx_log2` / `2^tx_log2` bytes. A
    /// [`UdpKind::Client`] socket's port was picked by the caller from the ephemeral range; it
    /// hears only from the remotes it was admitted to reach.
    pub fn udp_bind(
        &mut self,
        local: WireAddr,
        rx_log2: u8,
        tx_log2: u8,
        kind: UdpKind,
    ) -> Result<UdpId, UdpError> {
        let ifaces = self.udp_ifaces(local.ip);
        self.udp.bind(&mut self.sets, &ifaces, local, rx_log2, tx_log2, kind)
    }

    /// Datagrams dropped because their source was not an admitted remote.
    pub fn udp_unsolicited(&self) -> u64 {
        self.udp.unsolicited()
    }

    /// A UDP socket's object.
    pub fn udp_object(&self, sock: UdpId) -> Option<&SharedObject> {
        self.udp.object(sock)
    }

    /// `CLOSE` of a UDP socket; a group it was the last member of is left on the NICs.
    pub fn udp_close(&mut self, sock: UdpId) -> bool {
        let Self { udp, sets, ports, .. } = self;
        udp.close(sets, sock, &mut |group| {
            for nic in ports.iter_mut().filter_map(|p| p.nic.as_mut()) {
                let _ = nic.iface.leave_multicast_group(ip(group));
            }
        })
    }

    /// `UDP_JOIN` of `group` for bound socket `sock` (the caller asked policy). A group new to
    /// the table is joined on every NIC open for inbound now (its report leaves with the next
    /// turn), or at `ATTACH`.
    pub fn udp_join(&mut self, sock: UdpId, group: [u8; 4], now_ns: u64) -> Result<(), JoinError> {
        if !self.udp.join(sock, group)? {
            return Ok(());
        }
        let Self { ports, inbound, udp, next_ns, .. } = self;
        let open = ports.iter_mut().zip(inbound.iter()).filter(|(_, open)| **open);
        for nic in open.filter_map(|(port, _)| port.nic.as_mut()) {
            // The table is the library's group table (const-asserted in `udp`): a refusal here
            // is not expected; it is undone and answered as a full table.
            if nic.iface.join_multicast_group(ip(group)).is_err() {
                udp.unjoin(sock, group);
                return Err(JoinError::Full);
            }
            *next_ns = Some(now_ns);
        }
        Ok(())
    }

    /// The multicast groups held and their member counts.
    pub fn udp_groups(&self) -> impl Iterator<Item = ([u8; 4], u16)> + '_ {
        self.udp.groups()
    }

    /// `PING` of `to`; the result is a [`EngineEvent::Ping`] carrying `tag`.
    pub fn ping(
        &mut self,
        to: [u8; 4],
        seq: u16,
        give_up_ms: u32,
        tag: u32,
        now_ns: u64,
    ) -> Result<(), PingError> {
        let which = self.target(to);
        self.pings.start(to, which, seq, tag, now_ns, u64::from(give_up_ms) * 1_000_000)?;
        self.next_ns = Some(now_ns);
        Ok(())
    }

    /// Payload copies of ours (UDP only; TCP's one move is `tcp_counters().tx_moved`).
    pub fn copies(&self) -> Copies {
        self.copies
    }

    /// `lo`'s frames carried and dropped.
    pub fn loop_counters(&self) -> (u64, u32) {
        self.lo.counters()
    }

    fn traffic(&self) -> Traffic {
        let tcp = self.tcp_counters();
        let bytes = tcp.rx_bytes.wrapping_add(tcp.tx_bytes);
        let bytes = bytes.wrapping_add(self.copies.rx_bytes).wrapping_add(self.copies.tx_bytes);
        let mut sum = Traffic { rx: 0, tx: 0, lo: self.lo.counters().0, bytes };
        for phy in NicId::ALL.into_iter().filter_map(|n| self.device(n)) {
            let PhyCounters { rx_frames, tx_frames, .. } = phy.counters();
            (sum.rx, sum.tx) = (sum.rx.wrapping_add(rx_frames), sum.tx.wrapping_add(tx_frames));
        }
        sum
    }

    /// One turn at `now_ns`: inputs, at most [`MAX_ROUNDS`] polls, outputs. `admit` hears a UDP
    /// record's destination when it is not in its socket's ring of admitted remotes
    /// (netstackd's policy; a yes enters the ring); `on` every event.
    pub fn turn(
        &mut self,
        now_ns: u64,
        admit: &mut dyn FnMut(UdpId, WireAddr) -> bool,
        on: &mut dyn FnMut(EngineEvent),
    ) -> Progress {
        let now = instant(now_ns);
        let start = self.traffic();
        let mut events = 0u32;
        let mut emit = |e: EngineEvent| {
            events += 1;
            on(e);
        };
        for nic in NicId::ALL {
            if let Some(change) = self.ports[nic.idx()].pending_addr.take() {
                emit(EngineEvent::Addr { nic, change });
            }
            if let Some(phy) = self.device(nic) {
                phy.service();
            }
        }
        for set in &mut self.sets {
            set.before_poll();
        }
        for (port, set) in self.ports.iter_mut().zip(&mut self.sets) {
            if let Some(Nic { iface, .. }) = &port.nic {
                port.dhcp.before_poll(set, iface, now_ns);
            }
        }
        let map = self.route_map();
        let mut udp_edge = |sock, edges| emit(EngineEvent::Udp { sock, edges });
        let mut records =
            self.udp.before_poll(&mut self.sets, &mut self.copies, admit, &map, &mut udp_edge);
        let pings_sent = self.pings.before_poll(&mut self.sets, now_ns);
        for _ in 0..MAX_ROUNDS {
            let before = self.traffic();
            for (port, set) in self.ports.iter_mut().zip(&mut self.sets) {
                if let Some(Nic { iface, phy: Some(phy) }) = &mut port.nic {
                    phy.begin_round();
                    set.poll(iface, now, phy);
                }
            }
            self.lo.begin_round();
            self.sets[Which::Lo.idx()].poll(&mut self.lo_iface, now, &mut self.lo);
            let after = self.traffic();
            if (after.rx, after.tx, after.lo) == (before.rx, before.tx, before.lo) {
                break;
            }
        }
        for which in Which::ALL {
            let set = &mut self.sets[which.idx()];
            set.after_poll(|id, published| {
                emit(EngineEvent::Tcp { sock: TcpRef { which, id }, published })
            });
            for (id, last) in self.states[which.idx()].iter_mut() {
                match set.state(*id) {
                    Some(state) if state != *last => {
                        *last = state;
                        emit(EngineEvent::TcpState { sock: TcpRef { which, id: *id }, state });
                    }
                    _ => {}
                }
            }
        }
        let mut udp_edge = |sock, edges| emit(EngineEvent::Udp { sock, edges });
        records +=
            self.udp.after_poll(&mut self.sets, self.inbound, &mut self.copies, &mut udp_edge);
        self.pings.after_poll(&mut self.sets, now_ns, &mut |done| emit(EngineEvent::Ping(done)));
        let mut notify_driver = [false; MAX_NICS];
        let mut addressed = false;
        for nic in NicId::ALL {
            let (port, set) = (&mut self.ports[nic.idx()], &mut self.sets[nic.idx()]);
            port.resolver.after_poll(set, &mut |done| emit(EngineEvent::Resolved(done)));
            let Some(Nic { iface, phy }) = &mut port.nic else { continue };
            if let Some(change) = port.dhcp.after_poll(set, iface, now_ns) {
                let dns = port.dhcp.current().map_or([[0; 4]; 2], |s| s.dns);
                port.resolver.set_servers(set, dns);
                addressed = true;
                emit(EngineEvent::Addr { nic, change });
            }
            if let Some(phy) = phy {
                phy.service();
                notify_driver[nic.idx()] = phy.take_notify();
            }
        }
        if addressed {
            self.sync_lo();
        }
        self.next_ns = self.deadline(now);
        let end = self.traffic();
        Progress {
            frames_in: end.rx - start.rx,
            frames_out: end.tx - start.tx,
            lo_frames: end.lo - start.lo,
            bytes_applied: end.bytes.wrapping_sub(start.bytes),
            records,
            pings_sent,
            events,
            notify_driver,
        }
    }

    /// `lo` carries `127.0.0.1/8` and every NIC's own address (the hairpin).
    fn sync_lo(&mut self) {
        let own = self.route_map().own;
        self.lo_iface.update_ip_addrs(|a| {
            a.clear();
            let _ = a.push(IpCidr::new(ip(LOOPBACK), 8));
            for state in own.iter().flatten() {
                let _ = a.push(IpCidr::new(ip(state.addr), 32));
            }
        });
    }

    fn deadline(&mut self, now: Instant) -> Option<u64> {
        let to_ns = |t: Instant| u64::try_from(t.total_micros()).unwrap_or(0).saturating_mul(1000);
        let mut at = self.pings.next_deadline_ns();
        let mut fold = |t: Option<Instant>| {
            if let Some(ns) = t.map(to_ns) {
                at = Some(at.map_or(ns, |a: u64| a.min(ns)));
            }
        };
        for (port, set) in self.ports.iter_mut().zip(&mut self.sets) {
            if let Some(Nic { iface, phy: Some(_) }) = &mut port.nic {
                fold(set.poll_at(iface, now));
            }
        }
        fold(self.sets[Which::Lo.idx()].poll_at(&mut self.lo_iface, now));
        if self.lo.pending() > 0 {
            fold(Some(now));
        }
        at
    }

    /// The stack's ONE protocol deadline (absolute ns), recomputed at the end of every turn.
    pub fn next_deadline_ns(&self) -> Option<u64> {
        self.next_ns
    }

    /// The loop took the deadline; the next turn recomputes it.
    pub fn deadline_taken(&mut self) {
        self.next_ns = None;
    }

    /// Before parking: `true` = no device frame, no `lo` frame and no UDP record waits (every
    /// ring armed). Call [`Self::sleep_disarm`] on every wake. TCP sockets' client words are
    /// covered by the sessions' `stack_need_kick` (netstackd's).
    pub fn sleep_arm(&mut self) -> bool {
        // Every ring is armed, also behind one that has a frame waiting.
        let mut devices = true;
        for phy in NicId::ALL.into_iter().filter_map(|n| self.device(n)) {
            devices &= phy.sleep_arm();
        }
        let park = devices && self.lo.pending() == 0 && self.udp.sleep_arm();
        if !park {
            self.sleep_disarm();
        }
        park
    }

    /// Awake again.
    pub fn sleep_disarm(&mut self) {
        for phy in NicId::ALL.into_iter().filter_map(|n| self.device(n)) {
            phy.sleep_disarm();
        }
        self.udp.sleep_disarm();
    }

    /// For tests and the observer: the interface of `which` (addresses, routes).
    pub fn interface(&self, which: Which) -> Option<&Interface> {
        match which {
            Which::Lo => Some(&self.lo_iface),
            Which::Nic(n) => self.ports[n.idx()].nic.as_ref().map(|n| &n.iface),
        }
    }
}
