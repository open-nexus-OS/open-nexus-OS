// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: UDP sockets against their objects (RFC-0105 §2 "UDP socket object"): the object's
//! two record rings (the stack produces RX, consumes TX; `nexus_net::records`) on one side, the
//! library's small private packet buffers on the other. A socket bound to a loopback address
//! lives in `lo`'s set only; any other bind has a library socket in both sets (a datagram to
//! the own address takes `lo`, the hairpin).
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
//!   (`unsolicited`), never pushed. A bound socket ([`UdpKind::Bound`]) hears from anyone.
//! - An RX datagram leaves the library only when its record fits (`peek`, `push`, then the
//!   dequeue): nothing is lost to a full ring, the library holds it until the client reads.
//! - Every payload copy of ours goes through `copies::Copies`. Bounded: at most
//!   [`RECORDS_PER_TURN`] records per socket and direction per turn.

use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::{Consumer, Producer, Ring, HEADER_BYTES};
use nexus_net::layout::{
    udp as word, udp_object, udp_ring_slots, EPHEMERAL_PORTS, UDP_ADMIT_CACHE, UDP_PAYLOAD_MAX,
    UDP_SLOT_BYTES,
};
use nexus_net::records::{self, Peeked, Popped, PushError};
use nexus_net::wire::WireAddr;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;
use smoltcp::wire::{IpAddress, IpEndpoint, IpListenEndpoint, Ipv4Address};

use crate::copies::Copies;
use crate::engine::Which;
use crate::store::{SharedObject, StoreError};
use crate::tcp::Sockets;

/// UDP sockets the engine holds at most.
pub const MAX_UDP: usize = 1024;
/// Records one socket moves per direction in one turn.
pub const RECORDS_PER_TURN: u32 = 32;
const LIB_PACKETS: usize = 8;
const LIB_BYTES: usize = 8 * 1024;

// A client socket's port search (netstackd) finds a free ephemeral port within `MAX_UDP + 1`
// candidates only while every socket holds one port and the range is larger than the table.
const _: () = assert!(MAX_UDP < EPHEMERAL_PORTS as usize, "MAX_UDP + 1 ephemeral candidates");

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
    handles: [Option<SocketHandle>; 2],
    dropped: u32,
    kind: UdpKind,
    remotes: Remotes,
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
    /// Datagrams a client socket dropped: their source was not an admitted remote.
    unsolicited: u64,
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
        Self { socks: Vec::new(), unsolicited: 0 }
    }

    /// Datagrams client sockets dropped because their source was not an admitted remote.
    pub fn unsolicited(&self) -> u64 {
        self.unsolicited
    }

    /// A socket bound to `local` with RX/TX rings of `2^rx_log2` / `2^tx_log2` bytes, in the
    /// sets `ifaces` names. `kind` says who named the port (the caller picked it for a client).
    pub(crate) fn bind(
        &mut self,
        sets: &mut [Sockets; 2],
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
        let obj =
            Rc::new(SharedObject::new(bytes.next_multiple_of(4096)).map_err(|e| match e {
                StoreError::Range => UdpError::Range,
                StoreError::NoMemory => UdpError::NoMemory,
            })?);
        let ring = |at, log2| Ring::init(obj.clone(), at, UDP_SLOT_BYTES, udp_ring_slots(log2));
        let rx = ring(rx_at, rx_log2).map_err(|_| UdpError::Range)?.into_producer();
        let tx = ring(tx_at, tx_log2).map_err(|_| UdpError::Range)?.into_consumer();
        obj.write(word::LOCAL, &local.encode());
        let addr = (local.ip != [0; 4]).then(|| IpAddress::Ipv4(Ipv4Address::from(local.ip)));
        let mut handles = [None, None];
        for which in ifaces {
            let mut s = udp::Socket::new(lib_buffer(), lib_buffer());
            if s.bind(IpListenEndpoint { addr, port: local.port }).is_err() {
                Self::unbind(sets, &mut handles);
                return Err(UdpError::AddrInUse);
            }
            handles[which.idx()] = Some(sets[which.idx()].add(s));
        }
        self.socks[idx] =
            Some(Sock { obj, rx, tx, handles, dropped: 0, kind, remotes: Remotes::new() });
        Ok(UdpId(idx as u16))
    }

    fn unbind(sets: &mut [Sockets; 2], handles: &mut [Option<SocketHandle>; 2]) {
        for (set, h) in sets.iter_mut().zip(handles.iter_mut()) {
            if let Some(h) = h.take() {
                let _ = set.remove(h);
            }
        }
    }

    /// `CLOSE`: the library sockets leave their sets, then the object goes.
    pub(crate) fn close(&mut self, sets: &mut [Sockets; 2], id: UdpId) -> bool {
        let Some(mut sock) = self.socks.get_mut(id.index()).and_then(Option::take) else {
            return false;
        };
        Self::unbind(sets, &mut sock.handles);
        true
    }

    /// The socket's object (its capability for the client; on the host its client view).
    pub fn object(&self, id: UdpId) -> Option<&SharedObject> {
        Some(&self.socks.get(id.index())?.as_ref()?.obj)
    }

    /// Before the poll: every socket's TX records into the library, through `admit`.
    /// `route` picks the interface for a destination. Returns the records moved.
    pub(crate) fn before_poll(
        &mut self,
        sets: &mut [Sockets; 2],
        copies: &mut Copies,
        admit: &mut dyn FnMut(UdpId, WireAddr) -> bool,
        route: &dyn Fn([u8; 4]) -> Which,
        on: &mut dyn FnMut(UdpId, UdpEdges),
    ) -> u32 {
        let Self { socks, .. } = self;
        let mut moved = 0;
        for (i, slot) in socks.iter_mut().enumerate() {
            let Some(sock) = slot else { continue };
            let id = UdpId(i as u16);
            let mut writable = false;
            for _ in 0..RECORDS_PER_TURN {
                // Room in every set first: a popped record is never lost to a full library.
                let room = sock.handles.iter().zip(sets.iter_mut()).all(|(h, set)| {
                    h.and_then(|h| set.get_mut::<udp::Socket>(h)).is_none_or(|s| {
                        let free = s.payload_send_capacity().saturating_sub(s.send_queue());
                        s.can_send() && free >= UDP_PAYLOAD_MAX
                    })
                });
                if !room {
                    break;
                }
                // The destination first (the library hands out its slot only for one), then the
                // payload copied ONCE, straight from the ring into the library's slot (ours: 1).
                let (addr, len) = match records::peek(&mut sock.tx) {
                    Ok(Peeked::Record { addr, len }) => (addr, len),
                    Ok(Peeked::Dropped { notify }) => {
                        writable |= notify;
                        sock.drop_record();
                        continue;
                    }
                    Ok(Peeked::Empty) | Err(_) => break,
                };
                moved += 1;
                let handle = sock.handles[route(addr.ip).idx()];
                let lib = handle.and_then(|h| sets[route(addr.ip).idx()].get_mut::<udp::Socket>(h));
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

    /// After the poll: received datagrams into every socket's RX ring. Returns records moved.
    pub(crate) fn after_poll(
        &mut self,
        sets: &mut [Sockets; 2],
        copies: &mut Copies,
        on: &mut dyn FnMut(UdpId, UdpEdges),
    ) -> u32 {
        let Self { socks, unsolicited } = self;
        let mut moved = 0;
        for (i, slot) in socks.iter_mut().enumerate() {
            let Some(sock) = slot else { continue };
            // READABLE is the RX ring's empty → non-empty edge (RFC-0105 §2), whatever the
            // client's ring wake word says — it waits on the session's events, not on the ring.
            let empty_before = sock.rx.free().is_ok_and(|free| free == sock.rx.slots());
            let mut readable = false;
            let handles = sock.handles;
            for (h, set) in handles.iter().zip(sets.iter_mut()) {
                let Some(lib) = h.and_then(|h| set.get_mut::<udp::Socket>(h)) else { continue };
                for _ in 0..RECORDS_PER_TURN {
                    let Ok((payload, meta)) = lib.peek() else { break };
                    let from = WireAddr { ip: v4(meta.endpoint.addr), port: meta.endpoint.port };
                    // A client socket is no exposure: only a remote it was admitted to reach
                    // may answer it; anything else is taken out of the library, never pushed.
                    if sock.kind == UdpKind::Client && !sock.remotes.contains(from) {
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
