// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: netstackd's state (RFC-0105 §2): the engine, the session table, each session's
//! socket table, the device's doorbell, the policy cache, the counters — all owned by the one
//! service thread — and [`Sys`], the kernel as the stack uses it (capabilities, policyd, the
//! UART), so the whole control plane and the turn run on the host against a recorder.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/contract/` (sessions, sockets, policy, attach — host)
//!
//! INVARIANTS:
//! - A session is (kernel sender id, the number the process chose). A socket handle is resolved
//!   only in ONE session's own table ([`Session::resolve`]): index + generation. No table maps a
//!   bare handle or number to state.
//! - The reverse index ([`Owners`]) forgets a socket BEFORE the engine may reuse its id.
//! - Bounds: sessions ≤ 4 per identity / 32 in all, sockets ≤ 64 per session (const-asserted);
//!   multicast groups ≤ 4 per stack (the engine's table, `udp::MAX_GROUPS`, const-asserted there).

use alloc::vec::Vec;

use nexus_net::layout::{
    tcp as word, EPHEMERAL_PORTS, MAX_SOCKETS, SESSIONS_MAX, SESSIONS_PER_IDENTITY,
};
use nexus_net::wire::WireAddr;
use nexus_net_os::dhcp::AddrState;
use nexus_net_os::engine::{Engine, EngineEvent, TcpRef};
use nexus_net_os::store::SharedObject;
use nexus_net_os::tcp::TcpOptions;
use nexus_net_os::udp::{UdpId, UdpKind, MAX_GROUPS};
use nexus_net_os::TcpState;
use nexus_service_topology::{drivers_of, DevicePlane, PLANE_DRIVERS};

use super::address::Role;
use super::authz::AdmitCache;
use super::events::Events;

/// A capability slot of this process.
pub type Cap = u32;

/// Closed TCP sockets that may wait for their FIN or RST to leave at once; above it a closed
/// socket is dropped without one (counted).
pub const LINGER_MAX: usize = 256;
/// How long a closed socket's FIN may take before it is reset (the default give-up).
pub const LINGER_NS: u64 = 10_000_000_000;

const _: () = {
    assert!(SESSIONS_PER_IDENTITY == 4 && SESSIONS_MAX == 32, "RFC-0105 §2: 4 / 32 sessions");
    assert!(MAX_SOCKETS == 64, "RFC-0105 §2: 64 sockets per session");
    assert!(MAX_GROUPS == 4, "RFC-0105 §2: 4 multicast groups per stack");
    // A handle's low byte is the socket's place; a place number never reads as 0xFF, so no
    // handle equals `SESSION_SOCK`.
    assert!(MAX_SOCKETS < 0xFF);
};

/// The kernel as the stack uses it. The OS implementation is in `entry`; host tests record.
/// Every send is non-blocking: a peer that does not read loses its own frame.
pub trait Sys {
    /// One UART line (folded into the service's verdict in interactive boots).
    fn line(&mut self, text: &str);
    /// One UART line that is never folded: a refusal, the seam's status.
    fn witness(&mut self, text: &str);
    /// One wake frame on a SEND capability (an event endpoint, the driver's doorbell).
    /// `false` = the peer is gone (a full queue already holds a wake: `true`).
    fn notify(&mut self, endpoint: Cap) -> bool;
    /// Closes a capability.
    fn close(&mut self, cap: Cap);
    /// The byte length of a memory object capability; `None` for any other kind.
    fn object_len(&mut self, cap: Cap) -> Option<usize>;
    /// Maps the driver's device object read-write; takes `cap` (closed on failure).
    fn map_device(&mut self, cap: Cap, len: usize) -> Option<SharedObject>;
    /// Sends the `OPEN` answer on the client's event endpoint, moving a clone of `object`'s
    /// capability when there is one. `false` = not delivered.
    fn open_answer(&mut self, endpoint: Cap, answer: &[u8], object: Option<&SharedObject>) -> bool;
    /// Asks policyd (`OP_ABI_EVAL`) for `subject`; `None` = policyd could not be reached.
    fn policy(
        &mut self,
        subject: u64,
        class: u8,
        addr_class: u8,
        port: u16,
        addr: [u8; 4],
    ) -> Option<u8>;
    /// The network is up for the first time: the boot's bring-up lines are complete.
    fn settled(&mut self) {}
}

/// A socket of one session: its place in the session's table and that place's generation.
/// It names nothing outside the session it was made in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SockHandle(u32);

impl SockHandle {
    fn new(index: usize, generation: u32) -> Self {
        Self((generation & 0x00FF_FFFF) << 8 | (index as u32 & 0xFF))
    }

    /// A handle as a client sent it (resolved, never trusted).
    pub fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    /// The handle on the wire.
    pub fn raw(self) -> u32 {
        self.0
    }

    fn index(self) -> usize {
        (self.0 & 0xFF) as usize
    }
}

/// How a TCP connection ended, as [`Phase::observe`] reads it from the library's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The peer's FIN: `CLOSED` with `a = 0`.
    Fin,
    /// A reset: `CLOSED` with `a = 1`.
    Reset,
    /// Closed before it was established: `ERROR`.
    Refused,
}

/// The private shadow of a TCP socket's levels (the header's `state` word is written from it,
/// never read back).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Phase {
    pub established: bool,
    pub eof: bool,
    /// The client asked for FIN (`SHUTDOWN`).
    pub shut: bool,
    pub reset: bool,
    /// The end was reported (`CLOSED` reset or `ERROR`): nothing follows.
    pub done: bool,
    /// A backlog place saw RX go non-empty before it was accepted (replayed at accept).
    pub readable: bool,
}

impl Phase {
    /// Folds the library's state in: (`true` = just established, how it ended if it just did).
    pub(crate) fn observe(&mut self, state: TcpState) -> (bool, Option<End>) {
        use TcpState::{
            CloseWait, Closed, Closing, Established, FinWait1, FinWait2, LastAck, TimeWait,
        };
        let fin_seen = matches!(state, CloseWait | Closing | LastAck | TimeWait);
        let synced = fin_seen || matches!(state, Established | FinWait1 | FinWait2);
        let opened = synced && !self.established;
        self.established |= synced;
        let mut end = None;
        if fin_seen && !self.eof {
            self.eof = true;
            if !self.done {
                end = Some(End::Fin);
            }
        }
        if state == Closed && !self.done {
            self.done = true;
            if !self.established {
                end = Some(End::Refused);
            } else if !(self.eof && self.shut) {
                // No FIN from both sides: the peer's reset (or ours).
                self.reset = true;
                end = Some(End::Reset);
            }
        }
        (opened, end)
    }

    /// The header's `state` word.
    pub(crate) fn bits(&self) -> u32 {
        let bit = |on: bool, bit: u32| if on { bit } else { 0 };
        bit(self.established, word::ESTABLISHED)
            | bit(self.eof, word::RX_EOF)
            | bit(self.shut, word::TX_SHUT)
            | bit(self.reset, word::RESET)
    }
}

/// A connected or connecting TCP socket.
pub(crate) struct TcpSock {
    pub r: TcpRef,
    pub phase: Phase,
    /// `TCP_CONNECT`'s give-up while the handshake runs.
    pub give_up_at: Option<u64>,
}

/// One backlog place of a listener: a library socket waiting on the port with its object.
pub(crate) struct Place {
    pub r: TcpRef,
    pub phase: Phase,
}

/// A listening socket: its places in the interfaces the address lives in.
pub(crate) struct Listener {
    pub local: WireAddr,
    pub opts: TcpOptions,
    pub rx_log2: u8,
    pub tx_log2: u8,
    pub places: Vec<Place>,
}

/// A UDP socket (its admitted remotes live in the engine's socket, RFC-0105 §2).
pub(crate) struct UdpSock {
    pub id: UdpId,
    /// The bound address; a client socket's port is the one the stack picked.
    pub local: WireAddr,
    /// Who named the port: only a [`UdpKind::Bound`] socket may join a multicast group.
    pub kind: UdpKind,
    /// Refusal lines written for this socket's records (bounded, the count is not).
    pub deny_lines: u8,
}

pub(crate) enum Sock {
    Tcp(TcpSock),
    Listener(Listener),
    Udp(UdpSock),
}

pub(crate) struct Entry {
    pub handle: SockHandle,
    pub sock: Sock,
}

/// One session: who holds it, its event ring, its sockets.
pub(crate) struct Session {
    pub sender: u64,
    pub number: u32,
    /// Unique per `OPEN` for the life of the stack: what the reverse index and a ping name.
    pub epoch: u32,
    /// The op count at the holder's last request (the longest idle gives way).
    pub last_active: u64,
    pub events: Events,
    /// Exactly [`MAX_SOCKETS`] places.
    pub socks: Vec<Option<Entry>>,
    generation: u32,
}

impl Session {
    pub(crate) fn new(sender: u64, number: u32, epoch: u32, now_op: u64, events: Events) -> Self {
        let socks = (0..MAX_SOCKETS).map(|_| None).collect();
        Self { sender, number, epoch, last_active: now_op, events, socks, generation: 0 }
    }

    /// A free place, if the session holds fewer than [`MAX_SOCKETS`] sockets.
    pub(crate) fn free_index(&self) -> Option<usize> {
        self.socks.iter().position(Option::is_none)
    }

    /// Puts `sock` into the free place `index` (from [`Self::free_index`]) under a new handle.
    pub(crate) fn put(&mut self, index: usize, sock: Sock) -> SockHandle {
        self.generation = self.generation.wrapping_add(1);
        let handle = SockHandle::new(index, self.generation);
        if let Some(place) = self.socks.get_mut(index) {
            *place = Some(Entry { handle, sock });
        }
        handle
    }

    /// The place `handle` names in THIS session; `None` for a stale, foreign or made-up handle.
    pub(crate) fn resolve(&self, handle: SockHandle) -> Option<usize> {
        let index = handle.index();
        let entry = self.socks.get(index)?.as_ref()?;
        (entry.handle == handle).then_some(index)
    }

    pub(crate) fn handle_at(&self, index: usize) -> Option<SockHandle> {
        Some(self.socks.get(index)?.as_ref()?.handle)
    }

    pub(crate) fn take(&mut self, index: usize) -> Option<Entry> {
        self.socks.get_mut(index)?.take()
    }
}

/// Who a library socket belongs to: the session's epoch and the place in its table (a backlog
/// place names its listener's place).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub epoch: u32,
    pub index: u8,
}

/// The reverse index from the engine's ids to their owners.
#[derive(Default)]
pub(crate) struct Owners {
    tcp: [Vec<Option<Owner>>; 2],
    udp: Vec<Option<Owner>>,
}

fn slot(table: &mut Vec<Option<Owner>>, index: usize) -> &mut Option<Owner> {
    if table.len() <= index {
        table.resize(index + 1, None);
    }
    &mut table[index]
}

impl Owners {
    pub(crate) fn set_tcp(&mut self, r: TcpRef, owner: Owner) {
        *slot(&mut self.tcp[r.which.idx()], r.id.index()) = Some(owner);
    }

    pub(crate) fn clear_tcp(&mut self, r: TcpRef) {
        *slot(&mut self.tcp[r.which.idx()], r.id.index()) = None;
    }

    pub(crate) fn tcp(&self, r: TcpRef) -> Option<Owner> {
        *self.tcp[r.which.idx()].get(r.id.index())?
    }

    pub(crate) fn set_udp(&mut self, id: UdpId, owner: Owner) {
        *slot(&mut self.udp, id.index()) = Some(owner);
    }

    pub(crate) fn clear_udp(&mut self, id: UdpId) {
        *slot(&mut self.udp, id.index()) = None;
    }

    pub(crate) fn udp(&self, id: UdpId) -> Option<Owner> {
        *self.udp.get(id.index())?
    }
}

/// What was refused, clamped or lost (wrapping; the stats line and the tests read them).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Requests and kicks naming a session the sender does not hold.
    pub foreign_session: u32,
    /// Ops naming a handle that is nothing in the sender's session.
    pub foreign_socket: u32,
    /// Bodies that did not decode, unknown ops.
    pub malformed: u32,
    /// Frames of no protocol this endpoint speaks.
    pub unknown_frames: u32,
    /// Policy refusals (control ops and UDP records).
    pub denied: u32,
    /// `ATTACH` frames from a sender that is not the Net plane's driver, or a bad object.
    pub attach_refused: u32,
    /// `OPEN`s refused (no event endpoint, unattributed, no room, not delivered).
    pub open_refused: u32,
    /// Sessions that gave way to a newer one of their identity.
    pub evicted: u32,
    /// Sessions closed because their event ring was broken by the client.
    pub sessions_broken: u32,
    /// Closed sockets dropped without FIN/RST above [`LINGER_MAX`].
    pub linger_dropped: u32,
    /// `UDP_JOIN`s refused before policy: a client socket (the stack picked its port).
    pub join_refused: u32,
    /// `UDP_JOIN`s refused `NO_BUFS`: the stack's group table (`udp::MAX_GROUPS`) is full.
    pub groups_full: u32,
}

/// The device as the stack knows it: who may attach one, whether one is, how to wake it.
/// The interfaces the stack serves (RFC-0105 §1 amendment: one until the multi-interface RFC).
pub(crate) const MAX_IFACES: usize = 1;
/// Room for every declared driver of the Net plane.
pub(crate) const MAX_NET_DRIVERS: usize = 4;
const _: () = assert!(net_drivers() <= MAX_NET_DRIVERS && MAX_IFACES == 1);

/// The drivers the topology declares on the Net plane.
const fn net_drivers() -> usize {
    let (mut n, mut i) = (0, 0);
    while i < PLANE_DRIVERS.len() {
        n += matches!(PLANE_DRIVERS[i].1, DevicePlane::Net) as usize;
        i += 1;
    }
    n
}

pub(crate) struct Device {
    /// The service ids of the Net plane's declared drivers (RFC-0105 §1 amendment 2026-12-14).
    pub drivers: [u64; MAX_NET_DRIVERS],
    /// The driver whose `ATTACH` was taken first (0 = none yet): from then on the only sender
    /// accepted for this interface — its restart re-attaches, another driver is refused.
    pub bound: u64,
    pub attached: bool,
    /// The SEND half of the driver's `RING_NOTIFY`.
    pub doorbell: Option<Cap>,
}

/// An outstanding ping or name query: the engine's tag → the session and the value the client
/// gave (a ping's sequence, a query's tag), echoed in the event.
pub(crate) struct Outstanding {
    pub tag: u32,
    pub epoch: u32,
    pub client: u32,
}

/// A closed TCP socket whose FIN or RST has not left yet.
pub(crate) struct Linger {
    pub r: TcpRef,
    /// When a FIN that has not finished is given up (reset).
    pub until: u64,
    /// Reset: its RST leaves with the next turn's poll, then the socket goes.
    pub aborted: bool,
}

/// Lines printed once per boot.
#[derive(Default)]
pub(crate) struct Marks {
    pub iface_ok: bool,
    pub facade_up: bool,
    pub settled: bool,
    pub attach_lines: u8,
    /// An address applied before the link marker was written: its lines follow that marker.
    pub address_due: Option<AddrState>,
}

/// The stack service: the engine and everything the control plane keeps about its clients.
pub struct Stack<K: Sys> {
    pub(crate) engine: Engine,
    pub(crate) sys: K,
    pub(crate) sessions: Vec<Session>,
    pub(crate) owners: Owners,
    pub(crate) device: Device,
    /// The interface's configuration role (`address`): its state, the held address.
    pub(crate) iface: Role,
    /// What the stack last reported of the interface (`level`): the counter, the line said.
    pub(crate) level: super::level::Level,
    pub(crate) admitted: AdmitCache,
    /// Where the next client socket's port search starts (`EPHEMERAL_FIRST + cursor`).
    pub(crate) udp_cursor: u16,
    pub(crate) pings: Vec<Outstanding>,
    /// Name queries (`RESOLVE`), as the pings.
    pub(crate) resolves: Vec<Outstanding>,
    /// The engine tag of the next ping or query.
    pub(crate) tags: u32,
    pub(crate) lingering: Vec<Linger>,
    pub(crate) counters: Counters,
    pub(crate) marks: Marks,
    pub(crate) epochs: u32,
    /// Requests served (the idle clock of the sessions).
    pub(crate) ops: u64,
    /// The earliest give-up of the stack's own (a connect, a linger, the expiry of a held
    /// lease the DHCP unit does not possess); recomputed every turn.
    pub(crate) own_deadline: Option<u64>,
    pub(crate) scratch: Vec<EngineEvent>,
}

impl<K: Sys> Stack<K> {
    /// The stack with `lo` up, no device, no session. `seed` feeds the library's ISNs and ports.
    pub fn new(sys: K, seed: u64) -> Self {
        let mut drivers = [0u64; MAX_NET_DRIVERS];
        for (slot, id) in drivers.iter_mut().zip(drivers_of(DevicePlane::Net)) {
            *slot = nexus_abi::service_id_from_name(id.name().as_bytes());
        }
        Self {
            engine: Engine::new(seed),
            sys,
            sessions: Vec::new(),
            owners: Owners::default(),
            device: Device { drivers, bound: 0, attached: false, doorbell: None },
            iface: Role::default(),
            level: super::level::Level::default(),
            admitted: AdmitCache::new(),
            udp_cursor: (seed % u64::from(EPHEMERAL_PORTS)) as u16,
            pings: Vec::new(),
            resolves: Vec::new(),
            tags: 0,
            lingering: Vec::new(),
            counters: Counters::default(),
            marks: Marks::default(),
            epochs: 0,
            ops: 0,
            own_deadline: None,
            scratch: Vec::new(),
        }
    }

    /// The engine (objects for a reply's moved capability, the address, the counters).
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn sys(&self) -> &K {
        &self.sys
    }

    pub fn sys_mut(&mut self) -> &mut K {
        &mut self.sys
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// Sessions open now.
    pub fn sessions(&self) -> usize {
        self.sessions.len()
    }

    /// The stack's ONE protocol deadline (absolute ns): the engine's, folded with the stack's
    /// own give-ups.
    pub fn next_deadline(&self) -> Option<u64> {
        match (self.engine.next_deadline_ns(), self.own_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The loop took the deadline; the turn that follows recomputes both parts.
    pub fn deadline_taken(&mut self) {
        self.engine.deadline_taken();
        self.own_deadline = None;
    }

    pub(crate) fn note_deadline(&mut self, at: u64) {
        self.own_deadline = Some(self.own_deadline.map_or(at, |d| d.min(at)));
    }

    /// The sender's session with that number — the ONLY way a request reaches session state.
    pub(crate) fn session_of(&self, sender: u64, number: u32) -> Option<usize> {
        self.sessions.iter().position(|s| s.sender == sender && s.number == number)
    }

    pub(crate) fn session_by_epoch(&self, epoch: u32) -> Option<usize> {
        self.sessions.iter().position(|s| s.epoch == epoch)
    }

    /// The session and place a library TCP socket belongs to.
    pub(crate) fn locate_tcp(&self, r: TcpRef) -> Option<(usize, usize)> {
        let owner = self.owners.tcp(r)?;
        Some((self.session_by_epoch(owner.epoch)?, usize::from(owner.index)))
    }
}

/// The local and the peer address of a TCP socket as the library holds them (`None` until the
/// library holds both — then `TCP_ACCEPT` answers an address that does not decode, fail closed).
pub(crate) fn endpoints(engine: &Engine, r: TcpRef) -> Option<(WireAddr, WireAddr)> {
    engine.tcp_endpoints(r)
}
