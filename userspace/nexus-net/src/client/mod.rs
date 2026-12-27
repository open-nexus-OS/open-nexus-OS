// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: THE client library of socket contract v2 (RFC-0105 §2) — every client of
//! netstackd (ingressd, the selftest's net probes, dsoftbusd from step 10) speaks through it,
//! and no client keeps a private copy of the wire. The pure halves are host-tested over
//! `HostMem`: the session's event ring and queue (`events`), a TCP socket's window (`stream`),
//! a UDP socket's record rings (`udp`), a TCP socket as the `TcpStream` trait a protocol
//! library is written against (`io`). The OS half (`session`) opens the session on the
//! client's declared `NET_EVENTS` pair, runs the control exchanges and parks.
//!
//! The client API for a sequential caller (dsoftbusd's procedures, the selftest):
//! `Session::open` → `tcp_connect` / `tcp_listen` + `tcp_accept` / `udp_bind` → `wait_for`
//! the socket's event (`CONNECTED`, `ACCEPTED`, `READABLE`, `WRITABLE`, `CLOSED`, `ERROR`,
//! `PING`, `ADDR`) → `read` / `write` / `send_to` / `recv_from`. A caller with other members
//! (a server endpoint, its declared timer) builds a `Waiter` once and calls `wait_any`; a
//! caller on `nexus_ipc::service_loop` declares the event endpoint as a notify source and uses
//! `next_event` + `arm_park` in its drained hook. `Woke::Rescan` = events may be lost to the
//! client's view: re-read the levels (`TcpStream::state`, `readable`, `room`).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `events`, `stream`, `udp`, `io` unit tests (host); QEMU through its clients

pub mod events;
pub mod io;
pub mod stream;
pub mod udp;

#[cfg(nexus_env = "os")]
mod session;

#[cfg(nexus_env = "os")]
pub use session::{Listener, RadioDriver, Session, SessionIo, Tcp, TcpOptions, Udp, Waiter};

use crate::layout::Event;

/// Why a session call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallError {
    /// The stack answered with this status (`wire::status`).
    Status(u8),
    /// The exchange did not complete (a send refused, no answer among the strays).
    Transport,
    /// The stack is gone (EOF on the reply inbox or the event endpoint).
    Closed,
    /// The answer broke the contract (length, a missing or unexpected object, a bad ring).
    Protocol,
    /// An object could not be mapped.
    Memory,
}

impl CallError {
    /// The stack's status, when it answered one.
    pub fn status(&self) -> Option<u8> {
        match self {
            Self::Status(s) => Some(*s),
            _ => None,
        }
    }
}

/// What a wait returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Woke {
    /// The next (accepted) event.
    Event(Event),
    /// Events may be lost to this client's view: re-read the sockets' levels.
    Rescan,
    /// The caller's `extra[i]` member is ready (`wait_any`); the caller drains it.
    Member(usize),
}
