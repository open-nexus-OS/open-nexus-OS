// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: UDP sockets against their objects (RFC-0105 §2 "UDP socket object"): the object's
//! two record rings (the stack produces RX, consumes TX; `nexus_net::records`) on one side, the
//! library's small private packet buffers on the other. A socket bound to a loopback address
//! lives in `lo`'s set only; one bound to `0.0.0.0` has a library socket in every set, and each
//! record takes the interface of its destination (the own addresses take `lo`, the hairpin).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (UDP echo, a malformed record, a refused destination,
//!   `test_reject_unsolicited_datagram_on_a_client_socket`, `a_ninth_remote_replaces_the_oldest`)
//!
//! INVARIANTS:
//! - A TX record reaches the library only through `records::pop` (length, kind, reserved
//!   fields checked there) and admission: a destination in the socket's ring of the last
//!   `layout::UDP_ADMIT_CACHE` admitted remotes passes; a miss asks the caller's hook (policy
//!   stays in netstackd) and enters the ring only if the hook said yes, replacing the oldest —
//!   a refusal is never remembered. A malformed or refused record is dropped and counted in the
//!   object's `DROPPED` word (a private shadow, stored — never read back); it damages that
//!   socket's stream only.
//! - A client socket (the stack picked its port, [`UdpKind::Client`]) hears only from its ring:
//!   a datagram whose source is not in it at that moment is dequeued, dropped and counted
//!   (`unsolicited`), never pushed. A bound socket ([`UdpKind::Bound`]) hears from anyone on
//!   `lo` and on a NIC that takes inbound traffic; on any other NIC the client's rule holds.
//! - A record waits only for room behind ITS interface, never for another one's; a socket bound
//!   to an address sends nothing by an interface that does not own it (`RouteMap::may_send`).
//! - An RX datagram leaves the library only when its record fits (`peek`, `push`, then the
//!   dequeue): nothing is lost to a full ring, the library holds it until the client reads.
//! - Every payload copy of ours goes through `copies::Copies`. Bounded: at most
//!   [`RECORDS_PER_TURN`] records per socket and direction per turn.
//! - Multicast membership (`UDP_JOIN`): only a [`UdpKind::Bound`] socket joins, and only a group in
//!   224.0.0.0/4. The table holds at most [`MAX_GROUPS`] groups, the library's group table,
//!   const-asserted. A socket's memberships are one bit per group slot, and a group's `members` is
//!   the number of sockets with its bit set. So joining twice changes nothing, and `close`
//!   decrements exactly once per membership. A group whose count reaches 0 is reported to the
//!   caller, which leaves it on the interface, and its slot is freed.

use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::{Consumer, Producer, Ring, HEADER_BYTES};
use nexus_net::layout::{
    page_rounded, sizes_word, udp as word, udp_object, udp_ring_slots, EPHEMERAL_PORTS,
    UDP_ADMIT_CACHE, UDP_PAYLOAD_MAX, UDP_SLOT_BYTES,
};
use nexus_net::records::{self, Peeked, Popped, PushError};
use nexus_net::wire::{is_multicast_v4, WireAddr};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;
use smoltcp::wire::{IpAddress, IpEndpoint, IpListenEndpoint, Ipv4Address};

use crate::copies::Copies;
use crate::engine::{RouteMap, Which, MAX_NICS, SETS};
use crate::store::{SharedObject, StoreError};
use crate::tcp::Sockets;

/// UDP sockets the engine holds at most.
pub const MAX_UDP: usize = 1024;

/// Bytes the stack holds for a UDP socket object with rings of `2^rx_log2` / `2^tx_log2` bytes
/// (page-rounded, the capability's length); `None` outside the contract's range.
pub const fn udp_object_bytes(rx_log2: u8, tx_log2: u8) -> Option<usize> {
    match udp_object(rx_log2, tx_log2, HEADER_BYTES) {
        Some((_, _, bytes)) => Some(page_rounded(bytes)),
        None => None,
    }
}
/// Records one socket moves per direction in one turn.
pub const RECORDS_PER_TURN: u32 = 32;
const LIB_PACKETS: usize = 8;
const LIB_BYTES: usize = 8 * 1024;

// A client socket's port search (netstackd) finds a free ephemeral port within `MAX_UDP + 1`
// candidates only while every socket holds one port and the range is larger than the table.
const _: () = assert!(MAX_UDP < EPHEMERAL_PORTS as usize, "MAX_UDP + 1 ephemeral candidates");

/// Multicast groups the stack holds at most (RFC-0105 §2 "Multicast membership").
pub const MAX_GROUPS: usize = 4;

// The table is the library's group table: every group the table admits fits the NIC interface,
// so a join the table admitted is never refused by the library. A socket's memberships are one
// `u8` bitmask, and a group's member count fits `u16` (at most `MAX_UDP` sockets).
const _: () = {
    assert!(MAX_GROUPS == smoltcp::config::IFACE_MAX_MULTICAST_GROUP_COUNT, "RFC-0105 §2: 4");
    assert!(MAX_GROUPS <= u8::BITS as usize);
    assert!(MAX_UDP <= u16::MAX as usize);
};

/// Why a `UDP_JOIN` was refused by the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinError {
    /// No such socket.
    NoSocket,
    /// A client socket (the stack picked its port): it never joins.
    Client,
    /// Not in 224.0.0.0/4.
    NotMulticast,
    /// All [`MAX_GROUPS`] groups are held by other groups.
    Full,
}

/// One multicast group and the number of sockets that are members.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Group {
    addr: [u8; 4],
    members: u16,
}

/// Ends one socket's membership of group slot `slot`: clears its bit and decrements. Returns the
/// group when that was the last member (the caller leaves it on the interface).
fn drop_membership(
    groups: &mut [Option<Group>; MAX_GROUPS],
    bits: &mut u8,
    slot: usize,
) -> Option<[u8; 4]> {
    let bit = 1u8 << slot;
    if *bits & bit == 0 {
        return None;
    }
    *bits &= !bit;
    let place = groups.get_mut(slot)?;
    let group = place.as_mut()?;
    group.members = group.members.saturating_sub(1);
    if group.members > 0 {
        return None;
    }
    let addr = group.addr;
    *place = None;
    Some(addr)
}

/// Who named a UDP socket's port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UdpKind {
    /// The client named it (`net.bind` was asked): it hears from anyone.
    Bound,
    /// The stack picked it (`UDP_BIND` to port 0): it hears only from its admitted remotes.
    Client,
}

/// The last [`UDP_ADMIT_CACHE`] remotes admission said yes to, oldest replaced first.
struct Remotes {
    ring: [Option<WireAddr>; UDP_ADMIT_CACHE],
    next: usize,
}

impl Remotes {
    const fn new() -> Self {
        Self { ring: [None; UDP_ADMIT_CACHE], next: 0 }
    }

    fn contains(&self, remote: WireAddr) -> bool {
        self.ring.contains(&Some(remote))
    }

    /// A hit passes; a miss asks `ask` and remembers only a yes (degraded above the bound —
    /// a ninth remote replaces the oldest — never refused).
    fn admit(&mut self, remote: WireAddr, ask: impl FnOnce() -> bool) -> bool {
        if self.contains(remote) {
            return true;
        }
        let admitted = ask();
        if admitted {
            self.ring[self.next] = Some(remote);
            self.next = (self.next + 1) % UDP_ADMIT_CACHE;
        }
        admitted
    }
}

/// A UDP socket's place in the table (reused after close).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UdpId(u16);

impl UdpId {
    pub fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// Why a UDP socket was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UdpError {
    /// Ring sizes outside the contract, or port 0.
    Range,
    /// The table is full.
    Full,
    /// The kernel refused the object.
    NoMemory,
    /// The library refused the bind (the port is taken on that interface).
    AddrInUse,
}

/// What a turn did to one UDP socket, for the session's events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UdpEdges {
    /// A record was published while the client slept on its RX ring.
    pub readable: bool,
    /// Room was made while the client waited for space on its TX ring.
    pub writable: bool,
}

struct Sock {
    obj: Rc<SharedObject>,
    rx: Producer<Rc<SharedObject>>,
    tx: Consumer<Rc<SharedObject>>,
    /// The address it was bound to (`0.0.0.0` = any).
    local: [u8; 4],
    handles: [Option<SocketHandle>; SETS],
    dropped: u32,
    kind: UdpKind,
    remotes: Remotes,
    /// Bit `i` = member of group slot `i`.
    groups: u8,
}

impl Sock {
    fn drop_record(&mut self) {
        self.dropped = self.dropped.wrapping_add(1);
        self.obj.store32(word::DROPPED, self.dropped);
    }
}

/// The engine's UDP sockets.
pub struct UdpTable {
    socks: Vec<Option<Sock>>,
    /// Datagrams dropped where only answers may come in: not from an admitted remote.
    unsolicited: u64,
    /// The multicast groups bound sockets joined.
    groups: [Option<Group>; MAX_GROUPS],
}

impl Default for UdpTable {
    fn default() -> Self {
        Self::new()
    }
}

fn v4(addr: IpAddress) -> [u8; 4] {
    match addr {
        IpAddress::Ipv4(a) => a.octets(),
    }
}

impl UdpTable {
    pub fn new() -> Self {
        Self { socks: Vec::new(), unsolicited: 0, groups: [None; MAX_GROUPS] }
    }

    /// Datagrams dropped because their source was not an admitted remote.
    pub fn unsolicited(&self) -> u64 {
        self.unsolicited
    }

    /// A socket bound to `local` with RX/TX rings of `2^rx_log2` / `2^tx_log2` bytes, in the
    /// sets `ifaces` names. `kind` says who named the port (the caller picked it for a client).
    pub(crate) fn bind(
        &mut self,
        sets: &mut [Sockets; SETS],
        ifaces: &[Which],
        local: WireAddr,
        rx_log2: u8,
        tx_log2: u8,
        kind: UdpKind,
    ) -> Result<UdpId, UdpError> {
        let (rx_at, tx_at, bytes) =
            udp_object(rx_log2, tx_log2, HEADER_BYTES).ok_or(UdpError::Range)?;
        if local.port == 0 {
            return Err(UdpError::Range);
        }
        let idx = match self.socks.iter().position(Option::is_none) {
            Some(i) => i,
            None if self.socks.len() < MAX_UDP => {
                self.socks.push(None);
                self.socks.len() - 1
            }
            None => return Err(UdpError::Full),
        };
        let obj = Rc::new(SharedObject::new(page_rounded(bytes)).map_err(|e| match e {
            StoreError::Range => UdpError::Range,
            StoreError::NoMemory => UdpError::NoMemory,
        })?);
        // What was granted, for the client (amendment 2026-12-29); the stack never reads it.
        obj.store32(word::SIZES, sizes_word(rx_log2, tx_log2));
        let ring = |at, log2| Ring::init(obj.clone(), at, UDP_SLOT_BYTES, udp_ring_slots(log2));
        let rx = ring(rx_at, rx_log2).map_err(|_| UdpError::Range)?.into_producer();
        let tx = ring(tx_at, tx_log2).map_err(|_| UdpError::Range)?.into_consumer();
        obj.write(word::LOCAL, &local.encode());
        let addr = (local.ip != [0; 4]).then(|| IpAddress::Ipv4(Ipv4Address::from(local.ip)));
        let mut handles = [None; SETS];
        for which in ifaces {
            let mut s = udp::Socket::new(lib_buffer(), lib_buffer());
            if s.bind(IpListenEndpoint { addr, port: local.port }).is_err() {
                Self::unbind(sets, &mut handles);
                return Err(UdpError::AddrInUse);
            }
            handles[which.idx()] = Some(sets[which.idx()].add(s));
        }
        self.socks[idx] = Some(Sock {
            obj,
            rx,
            tx,
            local: local.ip,
            handles,
            dropped: 0,
            kind,
            remotes: Remotes::new(),
            groups: 0,
        });
        Ok(UdpId(idx as u16))
    }

    fn unbind(sets: &mut [Sockets; SETS], handles: &mut [Option<SocketHandle>; SETS]) {
        for (set, h) in sets.iter_mut().zip(handles.iter_mut()) {
            if let Some(h) = h.take() {
                let _ = set.remove(h);
            }
        }
    }

    /// `CLOSE`: the socket's memberships end (`left` hears every group whose last member it
    /// was), the library sockets leave their sets, then the object goes.
    pub(crate) fn close(
        &mut self,
        sets: &mut [Sockets; SETS],
        id: UdpId,
        left: &mut dyn FnMut([u8; 4]),
    ) -> bool {
        let Some(mut sock) = self.socks.get_mut(id.index()).and_then(Option::take) else {
            return false;
        };
        for slot in 0..MAX_GROUPS {
            if let Some(group) = drop_membership(&mut self.groups, &mut sock.groups, slot) {
                left(group);
            }
        }
        Self::unbind(sets, &mut sock.handles);
        true
    }

    /// `UDP_JOIN` of `group` for bound socket `id`. `Ok(true)` = the group is new to the table
    /// (the caller joins it on the interface); `Ok(false)` = already held (by this socket: no
    /// change; by others: one member more).
    pub(crate) fn join(&mut self, id: UdpId, group: [u8; 4]) -> Result<bool, JoinError> {
        if !is_multicast_v4(group) {
            return Err(JoinError::NotMulticast);
        }
        let Self { socks, groups, .. } = self;
        let sock = socks.get_mut(id.index()).and_then(Option::as_mut).ok_or(JoinError::NoSocket)?;
        if sock.kind == UdpKind::Client {
            return Err(JoinError::Client);
        }
        let held = groups.iter().position(|g| g.is_some_and(|g| g.addr == group));
        let slot = match held {
            Some(slot) => slot,
            None => groups.iter().position(Option::is_none).ok_or(JoinError::Full)?,
        };
        let bit = 1u8 << slot;
        if sock.groups & bit != 0 {
            return Ok(false);
        }
        let entry = groups[slot].get_or_insert(Group { addr: group, members: 0 });
        sock.groups |= bit;
        entry.members = entry.members.saturating_add(1);
        Ok(held.is_none())
    }

    /// Undoes a [`Self::join`] that reported a new group the interface then refused.
    pub(crate) fn unjoin(&mut self, id: UdpId, group: [u8; 4]) {
        let Self { socks, groups, .. } = self;
        let Some(sock) = socks.get_mut(id.index()).and_then(Option::as_mut) else { return };
        if let Some(slot) = groups.iter().position(|g| g.is_some_and(|g| g.addr == group)) {
            let _ = drop_membership(groups, &mut sock.groups, slot);
        }
    }

    /// The groups held and their member counts.
    pub fn groups(&self) -> impl Iterator<Item = ([u8; 4], u16)> + '_ {
        self.groups.iter().flatten().map(|g| (g.addr, g.members))
    }

    /// The socket's object (its capability for the client; on the host its client view).
    pub fn object(&self, id: UdpId) -> Option<&SharedObject> {
        Some(&self.socks.get(id.index())?.as_ref()?.obj)
    }

    /// Before the poll: every socket's TX records into the library, through `admit`.
    /// `map` picks the interface for a destination. Returns the records moved.
    pub(crate) fn before_poll(
        &mut self,
        sets: &mut [Sockets; SETS],
        copies: &mut Copies,
        admit: &mut dyn FnMut(UdpId, WireAddr) -> bool,
        map: &RouteMap,
        on: &mut dyn FnMut(UdpId, UdpEdges),
    ) -> u32 {
        let Self { socks, .. } = self;
        let mut moved = 0;
        for (i, slot) in socks.iter_mut().enumerate() {
            let Some(sock) = slot else { continue };
            let id = UdpId(i as u16);
            let mut writable = false;
            for _ in 0..RECORDS_PER_TURN {
                // The destination first (the library hands out its slot only for one), then the
                // payload copied ONCE, straight from the ring into the library's slot (ours: 1).
                // A record its interface has no room for stays in the ring.
                let (addr, len) = match records::peek(&mut sock.tx) {
                    Ok(Peeked::Record { addr, len }) => (addr, len),
                    Ok(Peeked::Dropped { notify }) => {
                        writable |= notify;
                        sock.drop_record();
                        continue;
                    }
                    Ok(Peeked::Empty) | Err(_) => break,
                };
                let which = map.target(addr.ip);
                let lib = sock.handles[which.idx()]
                    .filter(|_| map.may_send(which, sock.local))
                    .and_then(|h| sets[which.idx()].get_mut::<udp::Socket>(h));
                if lib.as_ref().is_some_and(|s| {
                    let free = s.payload_send_capacity().saturating_sub(s.send_queue());
                    !s.can_send() || free < UDP_PAYLOAD_MAX
                }) {
                    break;
                }
                moved += 1;
                let to = IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::from(addr.ip)), addr.port);
                let ring = &mut sock.tx;
                let remotes = &mut sock.remotes;
                let mut notify = false;
                let sent = match lib {
                    Some(s) if addr.port != 0 && remotes.admit(addr, || admit(id, addr)) => copies
                        .count_tx(|| {
                            let wrote =
                                s.send_with(len, to, |slot| match records::pop(ring, slot) {
                                    Ok(Popped::Record { len: got, notify: n, .. })
                                        if got == len =>
                                    {
                                        notify = n;
                                        got
                                    }
                                    _ => 0,
                                });
                            let ok = wrote.is_ok_and(|n| n == len);
                            (ok.then_some(len), ok)
                        }),
                    _ => false,
                };
                if !sent {
                    // Not sent (refused destination, no socket, the library said no): the record
                    // is given back unread if `pop` did not take it already.
                    if let Ok(Peeked::Record { addr: a, len: l }) = records::peek(ring) {
                        if a == addr && l == len {
                            notify |= records::skip(ring, len).unwrap_or(false);
                        }
                    }
                    sock.drop_record();
                }
                writable |= notify;
            }
            if writable {
                on(id, UdpEdges { readable: false, writable });
            }
        }
        moved
    }

    /// After the poll: received datagrams into every socket's RX ring. `inbound` names the NICs
    /// a bound socket hears anyone on. Returns records moved.
    pub(crate) fn after_poll(
        &mut self,
        sets: &mut [Sockets; SETS],
        inbound: [bool; MAX_NICS],
        copies: &mut Copies,
        on: &mut dyn FnMut(UdpId, UdpEdges),
    ) -> u32 {
        let Self { socks, unsolicited, .. } = self;
        let mut moved = 0;
        for (i, slot) in socks.iter_mut().enumerate() {
            let Some(sock) = slot else { continue };
            // READABLE is the RX ring's empty → non-empty edge (RFC-0105 §2), whatever the
            // client's ring wake word says — it waits on the session's events, not on the ring.
            let empty_before = sock.rx.free().is_ok_and(|free| free == sock.rx.slots());
            let mut readable = false;
            let handles = sock.handles;
            for (i, (h, set)) in handles.iter().zip(sets.iter_mut()).enumerate() {
                let Some(lib) = h.and_then(|h| set.get_mut::<udp::Socket>(h)) else { continue };
                // `lo` is behind the NICs in every table: no entry = open.
                let open = inbound.get(i).copied().unwrap_or(true) && sock.kind == UdpKind::Bound;
                for _ in 0..RECORDS_PER_TURN {
                    let Ok((payload, meta)) = lib.peek() else { break };
                    let from = WireAddr { ip: v4(meta.endpoint.addr), port: meta.endpoint.port };
                    // A client socket, or any socket on a NIC closed for inbound, is no
                    // exposure: only a remote it was admitted to reach may answer it; anything
                    // else is taken out of the library, never pushed.
                    if !open && !sock.remotes.contains(from) {
                        *unsolicited = unsolicited.wrapping_add(1);
                        let _ = lib.recv();
                        continue;
                    }
                    let pushed =
                        copies.count_rx(|| match records::push(&mut sock.rx, from, payload) {
                            Ok(notify) => (Some(payload.len()), Ok(notify)),
                            Err(e) => (None, Err(e)),
                        });
                    match pushed {
                        Ok(notify) => {
                            readable |= notify || empty_before;
                            moved += 1;
                        }
                        Err(PushError::Full) => break,
                        Err(PushError::TooBig | PushError::Ring(_)) => sock.drop_record(),
                    }
                    let _ = lib.recv();
                }
            }
            if readable {
                on(UdpId(i as u16), UdpEdges { readable, writable: false });
            }
        }
        moved
    }

    /// Before parking: `true` = no socket has a TX record waiting (each ring armed).
    pub(crate) fn sleep_arm(&mut self) -> bool {
        let mut park = true;
        for sock in self.socks.iter_mut().flatten() {
            park &= sock.tx.sleep_arm().unwrap_or(false);
        }
        if !park {
            self.sleep_disarm();
        }
        park
    }

    /// Awake again.
    pub(crate) fn sleep_disarm(&mut self) {
        for sock in self.socks.iter_mut().flatten() {
            sock.tx.sleep_disarm();
        }
    }
}

fn lib_buffer() -> udp::PacketBuffer<'static> {
    udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; LIB_PACKETS], vec![0u8; LIB_BYTES])
}
