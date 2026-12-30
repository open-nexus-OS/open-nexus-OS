// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: netstackd's control plane (RFC-0105 §2 "Control"): one request frame → at most one
//! reply — and exactly one for every call that brings a reply inbox: a client waits for it
//! without a clock, so what cannot be handed over is answered with a status ([`Stack::answer`]). The header names the op and the session number; the kernel names the sender. Every op
//! but `OPEN` first resolves (sender, number) in the session table, and a handle then only in
//! that session — there is no other way from a request to state. On a status session
//! (`state::Kind`) every op but `CLOSE_SESSION` answers `DENY` before the table. The driver's `ATTACH`
//! frames (RFC-0105 §1, `DESK` among them) arrive on the same endpoint and go to `attach`.
//!
//! The request AND reply bodies are `nexus_net::wire`'s (the reply table lives in
//! `nexus_net::wire`'s reply module) — ONE definition for the stack and every client.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/{sessions,sockets,policy,attach,radio,status,undelivered}.rs`

mod attach;
mod misc;
mod session;
mod tcp;
mod udp;

use nexus_net::wire::{self, status, ADDR_LEN, REPLY_HEADER_LEN};
pub use nexus_net::wire::{
    ACCEPT_REPLY_LEN, IF_CONFIGURED, IF_GATEWAY, IF_INFO_REPLY_LEN, IF_LEASED, SOCK_REPLY_LEN,
};
use nexus_net_os::engine::{NicId, TcpRef};
use nexus_net_os::udp::UdpId;

use super::authz;
use super::state::{Cap, Handed, Kind, SockHandle, Stack, Sys};

/// The longest reply frame.
pub const REPLY_MAX: usize = REPLY_HEADER_LEN + IF_INFO_REPLY_LEN;

/// One received request: the kernel's sender id, the bytes, the capability that moved with it
/// (a reply inbox; for `OPEN` the event endpoint; for `ATTACH` frames the driver's capability).
pub struct Incoming<'a> {
    pub sender: u64,
    pub frame: &'a [u8],
    pub cap: Option<Cap>,
}

/// The capability a reply moves: the caller clones it from the object the engine holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    None,
    /// A TCP socket's object.
    Tcp(TcpRef),
    /// A UDP socket's object.
    Udp(UdpId),
    /// The SEND half of the stack's `DEVICE_NOTIFY` (the answer to the driver's `NOTIFY`).
    DeviceNotify,
    /// The desk held for this interface's driver (the answer to `RADIO`): a clone, the held
    /// one stays.
    Desk(NicId),
}

/// A socket a reply hands out: if the reply cannot be delivered, [`Stack::answer`] closes
/// it (nobody else could).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Made {
    epoch: u32,
    handle: SockHandle,
}

/// One reply frame and what moves with it.
#[derive(Clone, Copy, Debug)]
pub struct Reply {
    /// The op it answers.
    op: u8,
    bytes: [u8; REPLY_MAX],
    len: usize,
    pub moved: Moved,
    pub made: Option<Made>,
}

impl Reply {
    /// The frame.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// A reply that carries only a status.
    pub(crate) fn status(op: u8, status: u8) -> Self {
        Self::with_body(op, status, &[])
    }

    fn with_body(op: u8, status: u8, body: &[u8]) -> Self {
        let mut bytes = [0u8; REPLY_MAX];
        let mut head = [0u8; REPLY_HEADER_LEN];
        wire::encode_reply_header(&mut head, op, status);
        bytes[..REPLY_HEADER_LEN].copy_from_slice(&head);
        // Bodies are built here from fixed-size parts; one that would not fit is cut, never
        // written past the frame.
        let len = body.len().min(REPLY_MAX - REPLY_HEADER_LEN);
        bytes[REPLY_HEADER_LEN..REPLY_HEADER_LEN + len].copy_from_slice(&body[..len]);
        Self { op, bytes, len: REPLY_HEADER_LEN + len, moved: Moved::None, made: None }
    }

    /// `OK` with a socket handle (and the object that moves with it, if any).
    pub(crate) fn sock(op: u8, epoch: u32, handle: SockHandle, moved: Moved) -> Self {
        let mut reply = Self::with_body(op, status::OK, &handle.raw().to_le_bytes());
        reply.moved = moved;
        reply.made = Some(Made { epoch, handle });
        reply
    }

    /// `TCP_ACCEPT`'s `OK`: the socket, its peer, its object.
    pub(crate) fn accepted(
        epoch: u32,
        handle: SockHandle,
        peer: [u8; ADDR_LEN],
        r: TcpRef,
    ) -> Self {
        let mut body = [0u8; ACCEPT_REPLY_LEN];
        body[..4].copy_from_slice(&handle.raw().to_le_bytes());
        body[4..].copy_from_slice(&peer);
        let mut reply = Self::with_body(wire::OP_TCP_ACCEPT, status::OK, &body);
        reply.moved = Moved::Tcp(r);
        reply.made = Some(Made { epoch, handle });
        reply
    }
}

/// What one request did to its capability and what goes back.
pub struct Outcome {
    /// The reply, when the op has one. Without a moved reply inbox it goes nowhere.
    pub reply: Option<Reply>,
    /// The stack kept the moved capability (the event endpoint, the device object, the
    /// doorbell) or closed it: the caller neither answers on it nor closes it.
    pub cap_taken: bool,
}

impl Outcome {
    pub(crate) fn none() -> Self {
        Self { reply: None, cap_taken: false }
    }

    pub(crate) fn taken() -> Self {
        Self { reply: None, cap_taken: true }
    }

    fn reply(reply: Reply) -> Self {
        Self { reply: Some(reply), cap_taken: false }
    }
}

/// An op of a session: `(stack, now, session index, body) → reply`.
type Handler<K> = fn(&mut Stack<K>, u64, usize, &[u8]) -> Reply;

/// The ops table (RFC-0105 §2). `OPEN` and `KICK` are not in it: they are not calls of a session
/// (one makes it, the other has no reply).
fn handler<K: Sys>(op: u8) -> Option<Handler<K>> {
    Some(match op {
        wire::OP_CLOSE_SESSION => Stack::close_session_op,
        wire::OP_TCP_CONNECT => Stack::tcp_connect,
        wire::OP_TCP_LISTEN => Stack::tcp_listen,
        wire::OP_TCP_ACCEPT => Stack::tcp_accept,
        wire::OP_UDP_BIND => Stack::udp_bind,
        wire::OP_UDP_JOIN => Stack::udp_join,
        wire::OP_SHUTDOWN => Stack::shutdown,
        wire::OP_CLOSE => Stack::close,
        wire::OP_PING => Stack::ping,
        wire::OP_IF_INFO => Stack::if_info,
        wire::OP_RESOLVE => Stack::resolve,
        wire::OP_RADIO => Stack::radio,
        _ => return None,
    })
}

impl<K: Sys> Stack<K> {
    /// Serves one request frame at `now` (nsec).
    pub fn on_request(&mut self, now: u64, request: Incoming<'_>) -> Outcome {
        self.ops = self.ops.wrapping_add(1);
        if let Some(op) = attach::parse(request.frame) {
            return self.on_device_frame(now, &request, op);
        }
        let Some((header, body)) = wire::decode_header(request.frame) else {
            self.counters.unknown_frames = self.counters.unknown_frames.wrapping_add(1);
            return Outcome::none();
        };
        match header.op {
            wire::OP_OPEN => return self.open(now, &request, header.session, body),
            wire::OP_KICK => {
                self.kick(request.sender, header.session);
                return Outcome::none();
            }
            _ => {}
        }
        // Identity = the kernel's sender id; the number only picks among the sender's own.
        let Some(si) = self.session_of(request.sender, header.session) else {
            self.counters.foreign_session = self.counters.foreign_session.wrapping_add(1);
            return Outcome::reply(Reply::status(header.op, status::NOT_FOUND));
        };
        self.sessions[si].last_active = self.ops;
        // A status session may end itself and nothing else: every other op — known or not — is
        // refused here, before its body is read and before anything is asked on its behalf.
        if self.sessions[si].kind() == Kind::Status && header.op != wire::OP_CLOSE_SESSION {
            let Self { sys, counters, marks, .. } = self;
            authz::refuse_session(sys, counters, marks, request.sender);
            return Outcome::reply(Reply::status(header.op, status::DENY));
        }
        Outcome::reply(match handler::<K>(header.op) {
            Some(run) => run(self, now, si, body),
            None => self.malformed(header.op, status::UNSUPPORTED),
        })
    }

    /// Sends `reply` on the request's `inbox`, with a clone of what it hands out. What could not
    /// be delivered as it is — no inbox, a full one, nothing to clone, a capability the kernel
    /// moves for nobody because its endpoint died — is undone, and the client hears that: it
    /// waits for an answer, and nothing else would wake it. The caller closes `inbox`.
    pub fn answer(&mut self, now: u64, inbox: Option<Cap>, reply: &Reply) {
        if inbox.is_some_and(|inbox| self.deliver(inbox, reply)) {
            return;
        }
        if let Some(made) = reply.made {
            self.unmake(now, made);
        }
        if let (Some(inbox), Some(instead)) = (inbox, self.instead_of(reply)) {
            let _ = self.deliver(inbox, &instead);
        }
    }

    fn deliver(&mut self, inbox: Cap, reply: &Reply) -> bool {
        let with = match reply.moved {
            Moved::None => Some(Handed::Nothing),
            Moved::DeviceNotify => Some(Handed::DeviceNotify),
            Moved::Tcp(r) => self.engine.tcp_object(r).map(Handed::Stream),
            Moved::Udp(id) => self.engine.udp_object(id).map(Handed::Datagrams),
            Moved::Desk(nic) => self.desk(nic).map(|(_, held)| Handed::Endpoint(held)),
        };
        with.is_some_and(|with| self.sys.answer(inbox, reply.bytes(), with))
    }

    /// What is said when `reply` was to move something and could not.
    fn instead_of(&mut self, reply: &Reply) -> Option<Reply> {
        match reply.moved {
            Moved::None => None,
            Moved::Tcp(_) | Moved::Udp(_) => Some(Reply::status(reply.op, status::NO_BUFS)),
            Moved::DeviceNotify => Some(attach::notify_refused()),
            // The driver died with its desk and nobody told the stack yet: it learns it here.
            Moved::Desk(nic) => {
                let gone = self.probe_driver(nic);
                if gone {
                    self.sys.line("netstackd: radio desk dead (a client asked)");
                }
                let status = if gone { status::EMPTY } else { status::NO_BUFS };
                Some(Reply::status(reply.op, status))
            }
        }
    }

    fn unmake(&mut self, now: u64, made: Made) {
        let Some(si) = self.session_by_epoch(made.epoch) else { return };
        if let Some(index) = self.sessions[si].resolve(made.handle) {
            let sender = self.sessions[si].sender;
            if let Some(entry) = self.sessions[si].take(index) {
                self.drop_sock(now, sender, entry.sock);
            }
        }
    }

    /// Counts a body that did not decode (or an unknown op) and answers `status`.
    pub(crate) fn malformed(&mut self, op: u8, status: u8) -> Reply {
        self.counters.malformed = self.counters.malformed.wrapping_add(1);
        Reply::status(op, status)
    }

    /// The place `raw` names in session `si`, counted when it names nothing there.
    pub(crate) fn resolve_sock(&mut self, si: usize, raw: u32) -> Option<usize> {
        let found = self.sessions[si].resolve(SockHandle::from_raw(raw));
        if found.is_none() {
            self.counters.foreign_socket = self.counters.foreign_socket.wrapping_add(1);
        }
        found
    }
}
