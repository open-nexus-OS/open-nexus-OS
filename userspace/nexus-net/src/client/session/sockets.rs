// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the calls of a session that make a socket (RFC-0105 §2): `TCP_CONNECT`,
//! `TCP_LISTEN`, `TCP_ACCEPT`, `UDP_BIND`. The sizes a client names are a wish; the stack grants
//! them or smaller ones (amendment 2026-12-29). So the object is mapped with the length its
//! capability has (`cap_query`, refused above the largest object of its kind), and the socket's
//! sizes are read from the object's `SIZES` word — once, checked against that length
//! (`TcpStream::attach`, `UdpSocket::granted`) before any window or ring is built.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the checks are pure and host-tested (`layout`:
//!   `test_reject_header_sizes_outside_the_object`; `stream`, `udp`: the reject tests of
//!   `attach` / `granted`); this file on QEMU through every client of the stack
//!
//! INVARIANTS:
//! - No window and no ring is built past the mapping: a wrong word, a wrong length or a reserved
//!   bit drops the mapping, closes the socket and is `CallError::Protocol`.
//! - A capability the answer moved is closed on every path that does not keep it mapped.

use alloc::rc::Rc;

use nexus_abi::shared_mem::MappedMem;
use nexus_abi::CapQuery;
use nexus_driverkit::shared_ring::HEADER_BYTES;

use super::{close, status, wire, CallError, Listener, Session, Tcp, TcpOptions, Udp};
use crate::client::stream::TcpStream;
use crate::client::udp::UdpSocket;
use crate::layout::{page_rounded, tcp_object_bytes, udp_object};
use crate::wire::{
    decode_sock_reply, AcceptReply, BindBody, ConnectBody, ListenBody, WireAddr, LOG2_MAX,
};

/// The largest TCP socket object the contract knows.
const TCP_OBJECT_MAX: usize = match tcp_object_bytes(LOG2_MAX, LOG2_MAX) {
    Some(bytes) => page_rounded(bytes),
    None => 0,
};
/// The largest UDP socket object the contract knows.
const UDP_OBJECT_MAX: usize = match udp_object(LOG2_MAX, LOG2_MAX, HEADER_BYTES) {
    Some((_, _, bytes)) => page_rounded(bytes),
    None => 0,
};
const _: () = assert!(TCP_OBJECT_MAX != 0 && UDP_OBJECT_MAX != 0);

impl Session {
    /// Maps the object `cap` of socket `handle` with the length the capability has, at most
    /// `most` bytes. On any refusal the capability is closed and so is the socket.
    fn map_object(&mut self, handle: u32, cap: u32, most: usize) -> Result<MappedMem, CallError> {
        let mut info = CapQuery::default();
        let len = match nexus_abi::cap_query(cap, &mut info) {
            Ok(()) => usize::try_from(info.len).unwrap_or(usize::MAX),
            Err(_) => 0,
        };
        if len == 0 || len > most {
            close(Some(cap));
            let _ = self.close(handle);
            return Err(CallError::Protocol);
        }
        // `map` takes the capability: closed with the mapping, or there when it is refused.
        MappedMem::map(cap, len).map_err(|_| {
            let _ = self.close(handle);
            CallError::Memory
        })
    }

    fn map_tcp(&mut self, handle: u32, cap: u32) -> Result<Tcp, CallError> {
        let mem = self.map_object(handle, cap, TCP_OBJECT_MAX)?;
        // A refusal drops the mapping (and with it the capability) inside `attach`.
        TcpStream::attach(handle, mem).ok_or_else(|| {
            let _ = self.close(handle);
            CallError::Protocol
        })
    }

    /// `TCP_CONNECT`: the socket now; `CONNECTED` or `ERROR` follows as its event. The socket
    /// has the sizes the stack granted (`Tcp::sizes`): `opts`' or smaller.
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
        self.map_tcp(handle, cap)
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
        Ok(Listener { handle })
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
        let sock = self.map_tcp(reply.sock, cap)?;
        Ok(Some((sock, reply.peer)))
    }

    /// `UDP_BIND` on `at` (a port is required), asking for rings of `2^rx_log2` / `2^tx_log2`
    /// bytes; the socket has what the stack granted (`Udp::sizes`): those or smaller.
    pub fn udp_bind(&mut self, at: WireAddr, rx_log2: u8, tx_log2: u8) -> Result<Udp, CallError> {
        let body = BindBody { addr: at, rx_log2, tx_log2 };
        let mut answer = self.call(wire::OP_UDP_BIND, &body.encode())?;
        let cap = answer.take_cap()?;
        let Some(handle) = decode_sock_reply(answer.body()) else {
            close(Some(cap));
            return Err(CallError::Protocol);
        };
        let mem = self.map_object(handle, cap, UDP_OBJECT_MAX)?;
        // A refusal drops the last `Rc` of the mapping inside `granted`.
        UdpSocket::granted(handle, Rc::new(mem)).map_err(|_| {
            let _ = self.close(handle);
            CallError::Protocol
        })
    }
}
