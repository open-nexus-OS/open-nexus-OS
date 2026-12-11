// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the network stack engine (RFC-0105 §1/§2, ADR of TASK-0375): two library interfaces
//! — the NIC over the device ring (`phy_ring`, in place) and `lo` (`phy_loop`, medium-ip, MTU
//! 4096, `127.0.0.1/8` plus the NIC's own address) — each with ONE socket set (`tcp::Sockets`;
//! UDP, ICMP and DHCP sockets enter it as its `Other` kinds). netstackd keeps no library call
//! outside this module tree: it opens sockets here, runs [`Engine::turn`] once per wake, arms
//! the timer with [`Engine::next_deadline_ns`] and parks after [`Engine::sleep_arm`].
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (mock driver ↔ engine ↔ client windows: TCP over the NIC
//!   and over `lo`, UDP, ping, DHCP and the static profile, the copy counters)
//!
//! INVARIANTS:
//! - The target class picks the interface: `127/8` and the own address → `lo`, else the NIC.
//!   A listener on `0.0.0.0` or the NIC's address has backlog places in both.
//! - A turn is bounded: inputs (client words, UDP records, pings) → at most [`MAX_ROUNDS`] poll
//!   rounds (each round's ingress capped by the devices) → outputs (heads, leases, records,
//!   events, buffers back to the driver). It reports what moved; nothing moved = park.
//! - No periodic timer: the only clock is the `now_ns` a turn is given, the only deadline
//!   `next_deadline_ns` = the library's `poll_at` over both interfaces and the pings' give-ups.
//! - No TCP socket leaves `tcp::Sockets` (by value or `&mut`); no client value reaches the
//!   library unclamped (`tcp`/`window` clamp, `records::pop` validates).
//! - The NIC interface's multicast groups are exactly the UDP table's groups (`udp_join` joins a
//!   new one, `udp_close` leaves an emptied one, a first `ATTACH` joins every held one).

use alloc::vec::Vec;

use nexus_driverkit::netring::STATE_ATTACHED;
use nexus_driverkit::shared_ring::RingError;
use nexus_net::layout::{EPHEMERAL_FIRST, EPHEMERAL_PORTS};
use nexus_net::wire::WireAddr;
use smoltcp::iface::{Config, Interface};
use smoltcp::socket::tcp as lib_tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{
    EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint, Ipv4Address,
};

use crate::copies::Copies;
use crate::dhcp::{AddrProfile, AddrState, Dhcp, LOOPBACK};
use crate::icmp::{PingDone, PingError, Pings};
use crate::phy_loop::PhyLoop;
use crate::phy_ring::{PhyCounters, PhyRing};
use crate::store::{DeviceObject, SharedObject, TcpObject};
use crate::tcp::{OpenError, Published, Sockets, TcpCounters, TcpId, TcpOptions};
use crate::udp::{JoinError, UdpEdges, UdpError, UdpId, UdpKind, UdpTable};

/// Poll rounds of one turn at most.
pub const MAX_ROUNDS: u32 = 8;

/// One of the two interfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Which {
    Nic,
    Lo,
}

impl Which {
    /// Index of the interface's socket set.
    pub fn idx(self) -> usize {
        match self {
            Which::Nic => 0,
            Which::Lo => 1,
        }
    }
}

/// A TCP socket: its interface and its place in that interface's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TcpRef {
    pub which: Which,
    pub id: TcpId,
}

/// Why a socket was not opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// The target needs the NIC and no device is attached.
    NoDevice,
    /// The TCP table refused (the object is dropped).
    Open(OpenError),
}

/// What a turn raised; netstackd turns these into session events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineEvent {
    /// A TCP socket's window edges (READABLE, WRITABLE, an abort).
    Tcp { sock: TcpRef, published: Published },
    /// A TCP socket's library state changed (CONNECTED, ACCEPTED, CLOSED are read from it).
    TcpState { sock: TcpRef, state: lib_tcp::State },
    /// A UDP socket's ring edges.
    Udp { sock: UdpId, edges: UdpEdges },
    /// The NIC's address changed (`ADDR`; `up` = configured).
    Addr { state: AddrState, up: bool },
    /// A ping finished (`PING`).
    Ping(PingDone),
}

/// The `a`/`b` words of an `ADDR` event (RFC-0105 §2).
pub fn addr_words(state: &AddrState, up: bool) -> (u32, u32) {
    (u32::from_le_bytes(state.addr), u32::from(state.prefix) | u32::from(up) << 8)
}

/// What one turn moved. Only real progress is reported, so `any()` = run again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub frames_in: u64,
    pub frames_out: u64,
    pub lo_frames: u64,
    /// TCP bytes applied (client tails and commits) and UDP payload bytes copied.
    pub bytes_applied: u64,
    pub records: u32,
    pub pings_sent: u32,
    pub events: u32,
    /// Buffers or frames were queued to the driver: notify it.
    pub notify_driver: bool,
}

impl Progress {
    pub fn any(&self) -> bool {
        self.frames_in | self.frames_out | self.lo_frames | self.bytes_applied != 0
            || self.records | self.pings_sent | self.events != 0
    }
}

struct Nic {
    iface: Interface,
    phy: Option<PhyRing>,
}

/// The stack: both interfaces, their sockets, the address source, the pings, the counters.
pub struct Engine {
    sets: [Sockets; 2],
    lo_iface: Interface,
    lo: PhyLoop,
    nic: Option<Nic>,
    udp: UdpTable,
    pings: Pings,
    dhcp: Dhcp,
    copies: Copies,
    states: [Vec<(TcpId, lib_tcp::State)>; 2],
    pending_addr: Option<(AddrState, bool)>,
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

impl Engine {
    /// The engine with `lo` up and no device; `seed` feeds the library's ISNs and ports.
    pub fn new(seed: u64) -> Self {
        let mut lo = PhyLoop::new();
        let mut cfg = Config::new(HardwareAddress::Ip);
        cfg.random_seed = seed;
        let mut lo_iface = Interface::new(cfg, &mut lo, Instant::ZERO);
        lo_iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(ip(LOOPBACK), 8));
        });
        Self {
            sets: [Sockets::new(), Sockets::new()],
            lo_iface,
            lo,
            nic: None,
            udp: UdpTable::new(),
            pings: Pings::default(),
            dhcp: Dhcp::default(),
            copies: Copies::default(),
            states: [Vec::new(), Vec::new()],
            pending_addr: None,
            next_ns: Some(0),
            port: (seed % u64::from(EPHEMERAL_PORTS)) as u16,
            seed,
        }
    }

    /// `ATTACH`: the device object (header checked, in-place layout checked), the address
    /// profile. A second attach replaces the device: lent buffers are forgotten, sockets and
    /// the lease live on. Publishes `STATE_ATTACHED` — notify the driver afterwards.
    pub fn attach(
        &mut self,
        dev: DeviceObject,
        profile: AddrProfile,
        now_ns: u64,
    ) -> Result<(), RingError> {
        let mut phy = PhyRing::attach(dev)?;
        let hw = HardwareAddress::Ethernet(EthernetAddress(phy.mac()));
        let iface = match self.nic.take() {
            Some(old) => {
                let mut iface = old.iface;
                iface.set_hardware_addr(hw);
                iface
            }
            None => {
                let mut cfg = Config::new(hw);
                cfg.random_seed = self.seed;
                let mut iface = Interface::new(cfg, &mut phy, instant(now_ns));
                // Groups joined before the first device: the table fits the library's.
                for (group, _) in self.udp.groups() {
                    let _ = iface.join_multicast_group(ip(group));
                }
                iface
            }
        };
        phy.set_state(STATE_ATTACHED);
        phy.service();
        let mut nic = Nic { iface, phy: Some(phy) };
        let applied =
            self.dhcp.start(profile, &mut self.sets[0], &mut nic.iface, &mut self.lo_iface);
        self.pending_addr = applied.map(|s| (s, true));
        self.nic = Some(nic);
        self.next_ns = Some(now_ns);
        Ok(())
    }

    /// The attached device (link, counters, faults); `None` before `ATTACH` or after a fault.
    pub fn device(&self) -> Option<&PhyRing> {
        self.nic.as_ref()?.phy.as_ref()
    }

    /// Closes a device that broke its ring (`device().broken()`); the interface stays.
    pub fn drop_device(&mut self) {
        if let Some(nic) = &mut self.nic {
            nic.phy = None;
        }
    }

    /// The NIC's address now.
    pub fn addr(&self) -> Option<AddrState> {
        self.dhcp.current()
    }

    /// The interface a remote address is reached over.
    pub fn target(&self, addr: [u8; 4]) -> Which {
        let own = self.dhcp.current().map(|s| s.addr);
        if addr[0] == 127 || own == Some(addr) {
            Which::Lo
        } else {
            Which::Nic
        }
    }

    /// The interfaces a listener (TCP backlog place, UDP bind) on `local` lives in.
    pub fn listen_ifaces(&self, local: [u8; 4]) -> &'static [Which] {
        let own = self.dhcp.current().map(|s| s.addr);
        match local {
            [127, ..] => &[Which::Lo],
            [0, 0, 0, 0] => &[Which::Nic, Which::Lo],
            a if own == Some(a) => &[Which::Nic, Which::Lo],
            _ => &[Which::Nic],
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
        let Self { sets, lo_iface, nic, .. } = self;
        let cx = match which {
            Which::Lo => lo_iface.context(),
            Which::Nic => nic.as_mut().ok_or(EngineError::NoDevice)?.iface.context(),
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

    /// Both tables' TCP byte counters, summed.
    pub fn tcp_counters(&self) -> TcpCounters {
        let [a, b] = [self.sets[0].counters(), self.sets[1].counters()];
        TcpCounters {
            rx_bytes: a.rx_bytes.wrapping_add(b.rx_bytes),
            tx_bytes: a.tx_bytes.wrapping_add(b.tx_bytes),
            tx_moved: a.tx_moved.wrapping_add(b.tx_moved),
            tx_dropped: a.tx_dropped.wrapping_add(b.tx_dropped),
            geometry: a.geometry.wrapping_add(b.geometry),
        }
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
        let ifaces = self.listen_ifaces(local.ip);
        self.udp.bind(&mut self.sets, ifaces, local, rx_log2, tx_log2, kind)
    }

    /// Datagrams client sockets dropped: their source was not an admitted remote.
    pub fn udp_unsolicited(&self) -> u64 {
        self.udp.unsolicited()
    }

    /// A UDP socket's object.
    pub fn udp_object(&self, sock: UdpId) -> Option<&SharedObject> {
        self.udp.object(sock)
    }

    /// `CLOSE` of a UDP socket; a group it was the last member of is left on the NIC.
    pub fn udp_close(&mut self, sock: UdpId) -> bool {
        let Self { udp, sets, nic, .. } = self;
        udp.close(sets, sock, &mut |group| {
            if let Some(nic) = nic.as_mut() {
                let _ = nic.iface.leave_multicast_group(ip(group));
            }
        })
    }

    /// `UDP_JOIN` of `group` for bound socket `sock` (the caller asked policy). A group new to
    /// the table is joined on the NIC now (its report leaves with the next turn), or at `ATTACH`.
    pub fn udp_join(&mut self, sock: UdpId, group: [u8; 4], now_ns: u64) -> Result<(), JoinError> {
        if !self.udp.join(sock, group)? {
            return Ok(());
        }
        if let Some(nic) = &mut self.nic {
            // The table is the library's group table (const-asserted in `udp`): a refusal here
            // is not expected; it is undone and answered as a full table.
            if nic.iface.join_multicast_group(ip(group)).is_err() {
                self.udp.unjoin(sock, group);
                return Err(JoinError::Full);
            }
            self.next_ns = Some(now_ns);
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

    fn moved(&self) -> (PhyCounters, u64, u64) {
        let phy = self.device().map(PhyRing::counters).unwrap_or_default();
        let tcp = self.tcp_counters();
        let bytes = tcp.rx_bytes.wrapping_add(tcp.tx_bytes);
        let bytes = bytes.wrapping_add(self.copies.rx_bytes).wrapping_add(self.copies.tx_bytes);
        (phy, self.lo.counters().0, bytes)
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
        let (phy0, lo0, bytes0) = self.moved();
        let mut events = 0u32;
        let mut emit = |e: EngineEvent| {
            events += 1;
            on(e);
        };
        if let Some((state, up)) = self.pending_addr.take() {
            emit(EngineEvent::Addr { state, up });
        }
        if let Some(phy) = self.device() {
            phy.service();
        }
        for set in &mut self.sets {
            set.before_poll();
        }
        let own = self.dhcp.current().map(|s| s.addr);
        let route = |a: [u8; 4]| if a[0] == 127 || own == Some(a) { Which::Lo } else { Which::Nic };
        let mut udp_edge = |sock, edges| emit(EngineEvent::Udp { sock, edges });
        let mut records =
            self.udp.before_poll(&mut self.sets, &mut self.copies, admit, &route, &mut udp_edge);
        let pings_sent = self.pings.before_poll(&mut self.sets, now_ns);
        for _ in 0..MAX_ROUNDS {
            let before = self.moved();
            let [nic_set, lo_set] = &mut self.sets;
            if let Some(Nic { iface, phy: Some(phy) }) = &mut self.nic {
                phy.begin_round();
                nic_set.poll(iface, now, phy);
            }
            self.lo.begin_round();
            lo_set.poll(&mut self.lo_iface, now, &mut self.lo);
            let after = self.moved();
            if (after.0.rx_frames, after.0.tx_frames, after.1)
                == (before.0.rx_frames, before.0.tx_frames, before.1)
            {
                break;
            }
        }
        for which in [Which::Nic, Which::Lo] {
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
        records += self.udp.after_poll(&mut self.sets, &mut self.copies, &mut udp_edge);
        self.pings.after_poll(&mut self.sets, now_ns, &mut |done| emit(EngineEvent::Ping(done)));
        let mut notify_driver = false;
        if let Some(nic) = &mut self.nic {
            let addr = self.dhcp.after_poll(&mut self.sets[0], &mut nic.iface, &mut self.lo_iface);
            if let Some((state, up)) = addr {
                emit(EngineEvent::Addr { state, up });
            }
            if let Some(phy) = &nic.phy {
                phy.service();
                notify_driver = phy.take_notify();
            }
        }
        self.next_ns = self.deadline(now);
        let (phy1, lo1, bytes1) = self.moved();
        Progress {
            frames_in: phy1.rx_frames - phy0.rx_frames,
            frames_out: phy1.tx_frames - phy0.tx_frames,
            lo_frames: lo1 - lo0,
            bytes_applied: bytes1.wrapping_sub(bytes0),
            records,
            pings_sent,
            events,
            notify_driver,
        }
    }

    fn deadline(&mut self, now: Instant) -> Option<u64> {
        let to_ns = |t: Instant| u64::try_from(t.total_micros()).unwrap_or(0).saturating_mul(1000);
        let mut at = self.pings.next_deadline_ns();
        let mut fold = |t: Option<Instant>| {
            if let Some(ns) = t.map(to_ns) {
                at = Some(at.map_or(ns, |a: u64| a.min(ns)));
            }
        };
        if let Some(Nic { iface, phy: Some(_) }) = &mut self.nic {
            fold(self.sets[0].poll_at(iface, now));
        }
        fold(self.sets[1].poll_at(&mut self.lo_iface, now));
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
        let dev = self.device().is_none_or(PhyRing::sleep_arm);
        let park = dev && self.lo.pending() == 0 && self.udp.sleep_arm();
        if !park {
            self.sleep_disarm();
        }
        park
    }

    /// Awake again.
    pub fn sleep_disarm(&mut self) {
        if let Some(phy) = self.device() {
            phy.sleep_disarm();
        }
        self.udp.sleep_disarm();
    }

    /// For tests and the observer: the interface of `which` (addresses, routes).
    pub fn interface(&self, which: Which) -> Option<&Interface> {
        match which {
            Which::Lo => Some(&self.lo_iface),
            Which::Nic => self.nic.as_ref().map(|n| &n.iface),
        }
    }
}
