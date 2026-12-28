// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a client's session with netstackd (RFC-0105 §2), OS target. `open` sends `OPEN`
//! moving the SEND half of the client's declared `NET_EVENTS` endpoint and takes the answer —
//! the session object — on that endpoint before the client's loop starts. Every op is one
//! exchange on the client's reply inbox (`exchange::send_call`, then the answer that carries
//! OUR op — a shared inbox's strays are dropped with any capability they moved), framed by
//! `wire` alone. Objects move with replies and are mapped with the size the client asked for.
//! Waiting is ONE park: on the event endpoint (`wait`), or on a waitset over it and the
//! caller's other members (`wait_any` with a `Waiter`) — never a clock here (a caller's bound
//! is its own declared timer, a waitset member). `KICK` goes out only when `take_kick` (or a
//! ring end) says the stack sleeps.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! The calls about the machine's interfaces are in `session/iface.rs`.
//! TEST_COVERAGE: the pure halves (`events`, `stream`, `udp`, `wire`) host-tested; this file on
//!   QEMU (`netstackd: facade up`, the selftest's `SELFTEST: net …` probes, `ingressd: port open`)

use alloc::rc::Rc;

use nexus_abi::shared_mem::MappedMem;
use nexus_abi::{IpcError, MsgHeader};
use nexus_ipc::exchange;
use nexus_ipc::timer::Waitset;
use nexus_service_topology::SlotPair;

mod iface;

pub use iface::RadioDriver;

use super::events::Events;
use super::io::{Io, Kicker};
use super::stream::{forward, Forward, TcpStream};
use super::udp::{Datagram, UdpSocket};
use super::{CallError, Woke};
use crate::layout::{tcp_object_bytes, udp_object, Event, SESSION_BYTES};
use crate::records::PushError;
use crate::window::take_kick;
use crate::wire::{
    self, decode_sock_reply, status, AcceptReply, BindBody, ConnectBody, IfInfo, JoinBody,
    ListenBody, OpenAnswer, PingBody, ResolveBody, WireAddr, CONNECT_BODY_LEN, HEADER_LEN,
    OPEN_ANSWER_LEN, REPLY_HEADER_LEN, TCP_LOG2_DEFAULT,
};

/// A TCP socket of a session on the OS.
pub type Tcp = TcpStream<MappedMem>;
/// A UDP socket of a session on the OS.
pub type Udp = UdpSocket<Rc<MappedMem>>;
/// A TCP socket of a session on the OS as `crate::TcpStream`.
pub type SessionIo = Io<MappedMem, Kicker>;

/// Frames on a shared reply inbox that are not this exchange's answer, dropped before the
/// call gives up (the same bound as `exchange::STRAYS_MAX`).
const STRAYS_MAX: usize = exchange::STRAYS_MAX;
/// The longest request frame (`TCP_CONNECT`).
const FRAME_MAX: usize = HEADER_LEN + CONNECT_BODY_LEN;
/// Receive buffer of a reply (the longest is `IF_INFO`'s; truncation is refused by length).
const REPLY_BUF: usize = 64;

/// A listener of a session; accepted sockets get its sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listener {
    handle: u32,
    rx_log2: u8,
    tx_log2: u8,
}

impl Listener {
    pub fn handle(&self) -> u32 {
        self.handle
    }
}

/// Connect/listen options (0 sizes = the contract's default, `give_up_ms` 0 = 10 s).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpOptions {
    pub flags: u8,
    pub rx_log2: u8,
    pub tx_log2: u8,
    pub give_up_ms: u32,
}

impl Default for TcpOptions {
    fn default() -> Self {
        Self { flags: 0, rx_log2: TCP_LOG2_DEFAULT, tx_log2: TCP_LOG2_DEFAULT, give_up_ms: 0 }
    }
}

/// A waitset over the session's event endpoint (member 0) and the caller's other members.
pub struct Waiter {
    set: Waitset,
}

impl Waiter {
    /// Releases the waitset.
    pub fn close(self) {
        self.set.close();
    }
}

/// One answered exchange: status, body, the capability it moved.
struct Answer {
    status: u8,
    body: [u8; REPLY_BUF],
    len: usize,
    cap: Option<u32>,
}

impl Answer {
    fn body(&self) -> &[u8] {
        &self.body[..self.len]
    }

    /// The moved capability of an `OK` answer that must carry one; any other is closed.
    fn take_cap(&mut self) -> Result<u32, CallError> {
        match (self.status, self.cap.take()) {
            (status::OK, Some(cap)) => Ok(cap),
            (status::OK, None) => Err(CallError::Protocol),
            (s, cap) => {
                close(cap);
                Err(CallError::Status(s))
            }
        }
    }
}

fn close(cap: Option<u32>) {
    if let Some(cap) = cap {
        let _ = nexus_abi::cap_close(cap);
    }
}

fn map_ipc(err: IpcError) -> CallError {
    match err {
        IpcError::PeerClosed => CallError::Closed,
        _ => CallError::Transport,
    }
}

/// One session.
pub struct Session {
    net: u32,
    reply: SlotPair,
    events_recv: u32,
    number: u32,
    events: Events<Rc<MappedMem>>,
    /// The stack's answer: 0 = a status session (it hears `STATUS`, every call is refused).
    max_sockets: u16,
}

impl Session {
    /// `OPEN` on netstackd's request endpoint `net`, moving `events.send` (this process's
    /// from now on is only the RECV half); the answer and the session object arrive on
    /// `events.recv`. `number` picks among this process's sessions (RFC-0122).
    pub fn open(
        net: u32,
        reply: SlotPair,
        events: SlotPair,
        number: u32,
    ) -> Result<Self, CallError> {
        Self::open_send(net, events.send, number)?;
        Self::open_take(net, reply, events.recv, number, 0)?.ok_or(CallError::Transport)
    }

    /// `OPEN`'s request alone, for a client whose loop waits on the event endpoint itself and
    /// must not wait for a stack that may not run (an app's host): `events_send` moves, the
    /// answer is taken with [`Self::open_answer`] once that endpoint reads ready.
    pub fn open_send(net: u32, events_send: u32, number: u32) -> Result<(), CallError> {
        let mut frame = [0u8; HEADER_LEN];
        wire::encode_header(&mut frame, wire::OP_OPEN, number);
        exchange::send_with_cap(net, &frame, events_send).map_err(|_| CallError::Transport)
    }

    /// The answer to [`Self::open_send`] if it has arrived (never waits): `None` = not yet.
    pub fn open_answer(
        net: u32,
        reply: SlotPair,
        events_recv: u32,
        number: u32,
    ) -> Result<Option<Self>, CallError> {
        Self::open_take(net, reply, events_recv, number, nexus_abi::IPC_SYS_NONBLOCK)
    }

    fn open_take(
        net: u32,
        reply: SlotPair,
        events_recv: u32,
        number: u32,
        wait: u32,
    ) -> Result<Option<Self>, CallError> {
        let mut hdr = MsgHeader::new(0, 0, 0, 0, 0);
        let mut buf = [0u8; OPEN_ANSWER_LEN + 2];
        let flags = nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF | wait;
        let n = match nexus_abi::ipc_recv_v1(events_recv, &mut hdr, &mut buf, flags, 0) {
            Ok(n) => n,
            Err(IpcError::QueueEmpty) if wait != 0 => return Ok(None),
            Err(e) => return Err(map_ipc(e)),
        };
        let cap = ((hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE) != 0).then_some(hdr.src);
        let answer = buf.get(..n).and_then(OpenAnswer::decode).filter(|a| a.session == number);
        let (answer, object) = match (answer, cap) {
            (Some(a), Some(cap)) if a.status == status::OK => (a, cap),
            (Some(a), cap) if a.status != status::OK => {
                close(cap);
                return Err(CallError::Status(a.status));
            }
            (_, cap) => {
                close(cap);
                return Err(CallError::Protocol);
            }
        };
        let mem = MappedMem::map(object, SESSION_BYTES).map_err(|_| CallError::Memory)?;
        let events_ring =
            Events::attach(Rc::new(mem), answer.slots).map_err(|_| CallError::Protocol)?;
        let max_sockets = answer.max_sockets;
        Ok(Some(Self { net, reply, events_recv, number, events: events_ring, max_sockets }))
    }

    /// The number this session was opened with.
    pub fn number(&self) -> u32 {
        self.number
    }

    /// The stack gave this identity the status right alone (RFC-0105 §2, amendment 2026-12-28).
    pub fn status_only(&self) -> bool {
        self.max_sockets == 0
    }

    // ----- control -------------------------------------------------------------------

    fn call(&self, op: u8, body: &[u8]) -> Result<Answer, CallError> {
        let mut frame = [0u8; FRAME_MAX];
        let len = HEADER_LEN + body.len();
        if len > FRAME_MAX {
            return Err(CallError::Protocol);
        }
        let mut head = [0u8; HEADER_LEN];
        wire::encode_header(&mut head, op, self.number);
        frame[..HEADER_LEN].copy_from_slice(&head);
        frame[HEADER_LEN..len].copy_from_slice(body);
        exchange::send_call(self.net, self.reply, &frame[..len])
            .map_err(|_| CallError::Transport)?;
        let flags = nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF;
        for _ in 0..STRAYS_MAX {
            let mut hdr = MsgHeader::new(0, 0, 0, 0, 0);
            let mut buf = [0u8; REPLY_BUF];
            let n = nexus_abi::ipc_recv_v1(self.reply.recv, &mut hdr, &mut buf, flags, 0)
                .map_err(map_ipc)?;
            let cap = ((hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE) != 0).then_some(hdr.src);
            let frame = buf.get(..n.min(REPLY_BUF)).unwrap_or(&[]);
            if let Some((st, body)) = wire::decode_reply(frame, op) {
                let mut answer = Answer { status: st, body: [0; REPLY_BUF], len: body.len(), cap };
                answer.body[..body.len()].copy_from_slice(body);
                return Ok(answer);
            }
            // Another leg of a shared inbox: dropped with what it moved.
            close(cap);
        }
        Err(CallError::Transport)
    }

    /// A status-only op.
    fn plain(&self, op: u8, body: &[u8]) -> Result<(), CallError> {
        let answer = self.call(op, body)?;
        close(answer.cap);
        match answer.status {
            status::OK => Ok(()),
            s => Err(CallError::Status(s)),
        }
    }

    /// `TCP_CONNECT`: the socket now; `CONNECTED` or `ERROR` follows as its event.
    pub fn tcp_connect(&mut self, to: WireAddr, opts: TcpOptions) -> Result<Tcp, CallError> {
        let body = ConnectBody {
            addr: to,
            flags: opts.flags,
            rx_log2: opts.rx_log2,
            tx_log2: opts.tx_log2,
            give_up_ms: opts.give_up_ms,
        };
        let mut answer = self.call(wire::OP_TCP_CONNECT, &body.encode())?;
        let cap = answer.take_cap()?;
        let Some(handle) = decode_sock_reply(answer.body()) else {
            close(Some(cap));
            return Err(CallError::Protocol);
        };
        self.map_tcp(handle, cap, opts.rx_log2, opts.tx_log2)
    }

    fn map_tcp(&mut self, handle: u32, cap: u32, rx: u8, tx: u8) -> Result<Tcp, CallError> {
        let Some(bytes) = tcp_object_bytes(rx, tx) else {
            close(Some(cap));
            let _ = self.close(handle);
            return Err(CallError::Protocol);
        };
        let Ok(mem) = MappedMem::map(cap, bytes) else {
            let _ = self.close(handle);
            return Err(CallError::Memory);
        };
        TcpStream::new(handle, mem, rx, tx).ok_or(CallError::Protocol)
    }

    /// `TCP_LISTEN` on `at` with `backlog` places (1..=8).
    pub fn tcp_listen(
        &mut self,
        at: WireAddr,
        backlog: u8,
        opts: TcpOptions,
    ) -> Result<Listener, CallError> {
        let body = ListenBody {
            addr: at,
            backlog,
            rx_log2: opts.rx_log2,
            tx_log2: opts.tx_log2,
            flags: opts.flags,
        };
        let answer = self.call(wire::OP_TCP_LISTEN, &body.encode())?;
        close(answer.cap);
        if answer.status != status::OK {
            return Err(CallError::Status(answer.status));
        }
        let handle = decode_sock_reply(answer.body()).ok_or(CallError::Protocol)?;
        Ok(Listener { handle, rx_log2: opts.rx_log2, tx_log2: opts.tx_log2 })
    }

    /// `TCP_ACCEPT`: `Ok(None)` = nothing established (wait for `ACCEPTED`); else the socket
    /// and the peer the stack's library holds (`None` = unattributable: fail closed).
    pub fn tcp_accept(
        &mut self,
        l: &Listener,
    ) -> Result<Option<(Tcp, Option<WireAddr>)>, CallError> {
        let mut answer = self.call(wire::OP_TCP_ACCEPT, &l.handle.to_le_bytes())?;
        if answer.status == status::EMPTY {
            close(answer.cap.take());
            return Ok(None);
        }
        let cap = answer.take_cap()?;
        let Some(reply) = AcceptReply::decode(answer.body()) else {
            close(Some(cap));
            return Err(CallError::Protocol);
        };
        let sock = self.map_tcp(reply.sock, cap, l.rx_log2, l.tx_log2)?;
        Ok(Some((sock, reply.peer)))
    }

    /// `UDP_BIND` on `at` (a port is required) with rings of `2^rx_log2` / `2^tx_log2` bytes.
    pub fn udp_bind(&mut self, at: WireAddr, rx_log2: u8, tx_log2: u8) -> Result<Udp, CallError> {
        let body = BindBody { addr: at, rx_log2, tx_log2 };
        let mut answer = self.call(wire::OP_UDP_BIND, &body.encode())?;
        let cap = answer.take_cap()?;
        let geometry = udp_object(rx_log2, tx_log2, nexus_driverkit::shared_ring::HEADER_BYTES);
        let (Some(handle), Some((_, _, bytes))) = (decode_sock_reply(answer.body()), geometry)
        else {
            close(Some(cap));
            return Err(CallError::Protocol);
        };
        let Ok(mem) = MappedMem::map(cap, bytes) else {
            let _ = self.close(handle);
            return Err(CallError::Memory);
        };
        UdpSocket::attach(handle, Rc::new(mem), rx_log2, tx_log2).map_err(|_| {
            let _ = self.close(handle);
            CallError::Protocol
        })
    }

    /// `UDP_JOIN`: multicast membership of `group` (224.0.0.0/4) for a fixed-port UDP socket of
    /// this session; it ends with the socket's close. `DENY` for a client socket or a group the
    /// profile does not admit at the socket's port, `NO_BUFS` when the stack's table is full.
    pub fn udp_join(&mut self, sock: u32, group: [u8; 4]) -> Result<(), CallError> {
        self.plain(wire::OP_UDP_JOIN, &JoinBody { sock, group }.encode())
    }

    /// `SHUTDOWN`: FIN after what is committed.
    pub fn shutdown(&mut self, sock: u32) -> Result<(), CallError> {
        self.plain(wire::OP_SHUTDOWN, &sock.to_le_bytes())
    }

    /// `CLOSE` of one socket or listener (drop its mapping after); its queued events go too.
    pub fn close(&mut self, sock: u32) -> Result<(), CallError> {
        let closed = self.plain(wire::OP_CLOSE, &sock.to_le_bytes());
        // The stack raises nothing for a closed socket: what it raised before is in the ring.
        let _ = self.events.discard(|e| e.sock == sock);
        closed
    }

    /// `PING` of `ip`; the result is a `PING` event (`a` = `seq`).
    pub fn ping(&mut self, ip: [u8; 4], seq: u32, give_up_ms: u32) -> Result<(), CallError> {
        self.plain(wire::OP_PING, &PingBody { ip, seq, give_up_ms }.encode())
    }

    /// `RESOLVE` of one A record for `name`; the answer is a `RESOLVED` event (`a` = `tag`). A
    /// name the wire refuses (empty, too long, a bad label) never leaves the client.
    pub fn resolve(&mut self, tag: u32, name: &[u8]) -> Result<(), CallError> {
        let mut body = [0u8; wire::RESOLVE_HEAD_LEN + wire::NAME_MAX];
        let len = ResolveBody { tag, name }.encode(&mut body).ok_or(CallError::Protocol)?;
        self.plain(wire::OP_RESOLVE, &body[..len])
    }

    /// `CLOSE_SESSION`: every socket of the session ends with it.
    pub fn close_session(self) -> Result<(), CallError> {
        self.plain(wire::OP_CLOSE_SESSION, &[])
    }

    /// `KICK` (fire-and-forget): only after `take_kick` or a ring end said the stack sleeps.
    fn kick(&self) {
        super::io::send_kick(self.net, self.number);
    }

    /// `tcp` behind `crate::TcpStream` with this session's kick rule (`client::io`), for a
    /// protocol library. The control exchanges stay here: retire the socket by its handle.
    pub fn io(&self, tcp: Tcp) -> SessionIo {
        Io::new(tcp, Kicker::new(self.net, self.number, self.events.words().clone()))
    }

    /// A socket word the stack waits for changed: kick when it armed `stack_need_kick`.
    fn changed(&self, word_changed: bool) {
        if word_changed && take_kick(self.events.words()) {
            self.kick();
        }
    }

    // ----- data ----------------------------------------------------------------------

    /// Reads and hands back up to `out.len()` bytes of `s`.
    pub fn read(&self, s: &mut Tcp, out: &mut [u8]) -> usize {
        let (n, word) = s.read(out);
        self.changed(word);
        n
    }

    /// Writes what the current lease of `s` takes; less than `src` = wait for `WRITABLE`.
    pub fn write(&self, s: &mut Tcp, src: &[u8]) -> usize {
        let (n, word) = s.write(src);
        self.changed(word);
        n
    }

    /// Commits what `TcpStream::fill` wrote into the lease of `s` (one commit per lease).
    pub fn commit(&self, s: &mut Tcp) -> bool {
        let committed = s.commit();
        self.changed(committed);
        committed
    }

    /// Moves `from`'s readable bytes into `to`'s lease (the gateway's proxy step).
    pub fn forward(&self, from: &mut Tcp, to: &mut Tcp) -> Forward {
        let f = forward(from, to);
        self.changed(f.kick);
        f
    }

    /// Queues one datagram; `Err(Full)` = no room now.
    pub fn send_to(&self, s: &mut Udp, to: WireAddr, payload: &[u8]) -> Result<(), PushError> {
        let sleeps = s.send_to(to, payload)?;
        if sleeps || take_kick(self.events.words()) {
            self.kick();
        }
        Ok(())
    }

    /// The next datagram of `s`, if one is there.
    pub fn recv_from(&self, s: &mut Udp, out: &mut [u8]) -> Result<Option<Datagram>, CallError> {
        let (got, sleeps) = s.recv_from(out).map_err(|_| CallError::Protocol)?;
        if sleeps {
            self.kick();
        }
        Ok(got)
    }

    // ----- events --------------------------------------------------------------------

    /// The oldest queued event, without waiting.
    pub fn next_event(&mut self) -> Result<Option<Event>, CallError> {
        self.events.next_event().map_err(|_| CallError::Protocol)
    }

    /// Drops the queued events naming `sock` (e.g. `SESSION_SOCK`'s `ADDR` edges once the
    /// level was read); what the ring holds is pulled first.
    pub fn forget(&mut self, sock: u32) {
        let _ = self.events.discard(|e| e.sock == sock);
    }

    /// Drops the queued events `stale` accepts (edges of a level the caller reads next — call
    /// it BEFORE reading the level, so an edge raised after the read is kept).
    pub fn discard(&mut self, stale: impl FnMut(&Event) -> bool) {
        let _ = self.events.discard(stale);
    }

    /// `true` once after events may be lost to this client's view: rescan the levels.
    pub fn take_rescan(&mut self) -> bool {
        self.events.take_rescan()
    }

    /// For a client on a service loop that waits on the event endpoint itself: `true` = the
    /// ring is empty and armed, park; `false` = events are there, take them first.
    pub fn arm_park(&mut self) -> Result<bool, CallError> {
        let park = self.events.sleep_arm().map_err(|_| CallError::Protocol)?;
        if !park {
            self.events.sleep_disarm();
        }
        Ok(park)
    }

    /// Awake again (a service loop's drained hook, first thing).
    pub fn disarm(&mut self) {
        self.events.sleep_disarm();
    }

    /// The next event `want` accepts (others stay queued), parking on the event endpoint.
    pub fn wait_for(&mut self, mut want: impl FnMut(&Event) -> bool) -> Result<Woke, CallError> {
        loop {
            if let Some(woke) = self.ready(&mut want)? {
                return Ok(woke);
            }
            if self.events.sleep_arm().map_err(|_| CallError::Protocol)? {
                let mut hdr = MsgHeader::new(0, 0, 0, 0, 0);
                let mut buf = [0u8; 8];
                let flags = nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF;
                let woke = nexus_abi::ipc_recv_v1(self.events_recv, &mut hdr, &mut buf, flags, 0);
                self.events.sleep_disarm();
                woke.map_err(map_ipc)?;
                self.drain_wakes()?;
            } else {
                self.events.sleep_disarm();
            }
        }
    }

    /// The next event, parking on the event endpoint.
    pub fn wait(&mut self) -> Result<Woke, CallError> {
        self.wait_for(|_| true)
    }

    /// A waitset over the event endpoint and `extra` (RECV slots of the caller's own members,
    /// e.g. its declared FAIL-witness timer).
    pub fn waiter(&self, extra: &[u32]) -> Result<Waiter, CallError> {
        let mut set = Waitset::over(&[self.events_recv]).map_err(|_| CallError::Transport)?;
        for slot in extra {
            set.add(*slot).map_err(|_| CallError::Transport)?;
        }
        Ok(Waiter { set })
    }

    /// The next event `want` accepts, or `Member(i)` when the caller's `extra[i]` is ready
    /// (the caller drains it). ONE park per pass, on the waiter's waitset.
    pub fn wait_any(
        &mut self,
        waiter: &Waiter,
        mut want: impl FnMut(&Event) -> bool,
    ) -> Result<Woke, CallError> {
        loop {
            if let Some(woke) = self.ready(&mut want)? {
                return Ok(woke);
            }
            let park = self.events.sleep_arm().map_err(|_| CallError::Protocol)?;
            if !park {
                self.events.sleep_disarm();
                continue;
            }
            let member = waiter.set.wait();
            self.events.sleep_disarm();
            match member.map_err(|_| CallError::Transport)? {
                0 => self.drain_wakes()?,
                i => return Ok(Woke::Member(i as usize - 1)),
            }
        }
    }

    fn ready(&mut self, want: &mut impl FnMut(&Event) -> bool) -> Result<Option<Woke>, CallError> {
        if let Some(e) = self.events.next_matching(want).map_err(|_| CallError::Protocol)? {
            return Ok(Some(Woke::Event(e)));
        }
        Ok(self.events.take_rescan().then_some(Woke::Rescan))
    }

    /// Empties the event endpoint's queue of wake frames (each `[1]`, no capability); the
    /// stack's death (EOF) is `Closed`.
    pub fn drain_wakes(&self) -> Result<(), CallError> {
        let flags =
            nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_EOF;
        loop {
            let mut hdr = MsgHeader::new(0, 0, 0, 0, 0);
            let mut buf = [0u8; 8];
            match nexus_abi::ipc_recv_v1(self.events_recv, &mut hdr, &mut buf, flags, 0) {
                Ok(_) => {
                    if (hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE) != 0 {
                        close(Some(hdr.src));
                    }
                }
                Err(IpcError::QueueEmpty) => return Ok(()),
                Err(e) => return Err(map_ipc(e)),
            }
        }
    }
}

const _: () = assert!(REPLY_BUF >= REPLY_HEADER_LEN + wire::IF_INFO_REPLY_LEN);
