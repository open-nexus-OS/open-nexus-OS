// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The pure rules of dsoftbusd's waits on socket contract v2 (RFC-0105 §2): which event
//! ends which wait, what a socket's header levels say next, and the bus's datagram bound. A wait
//! accepts only the edges of THE socket it waits for (plus the session's own end); every other
//! event stays queued for the blocking point that asks for it.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/reject_transport_validation.rs` (host, via #[path])
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use nexus_net::layout::{event, tcp, Event, SESSION_SOCK};
use nexus_net::wire::status;

/// The edges that end a read wait on a TCP socket.
pub(crate) const READ_ENDS: &[u8] = &[event::READABLE, event::CLOSED, event::ERROR];
/// The edges that end a write wait on a TCP socket.
pub(crate) const WRITE_ENDS: &[u8] = &[event::WRITABLE, event::CLOSED, event::ERROR];
/// The edges that end a dial (`TCP_CONNECT`).
pub(crate) const DIAL_ENDS: &[u8] = &[event::CONNECTED, event::CLOSED, event::ERROR];
/// The edge that ends an accept wait on a listener.
pub(crate) const ACCEPT_ENDS: &[u8] = &[event::ACCEPTED];
/// The edges that end a receive wait on a UDP socket.
pub(crate) const UDP_ENDS: &[u8] = &[event::READABLE, event::ERROR];

/// The bus's datagram bound (announce and QUIC frames).
pub(crate) const UDP_PAYLOAD_MAX: usize = 256;

/// `e` ends a wait on `sock` for one of `kinds` — or the session itself ended.
pub(crate) fn ends(sock: u32, kinds: &[u8], e: &Event) -> bool {
    session_closed(e) || (e.sock == sock && kinds.contains(&e.kind))
}

/// netstackd ended this session (an identity's longest-idle one gave way): every wait fails.
pub(crate) fn session_closed(e: &Event) -> bool {
    e.sock == SESSION_SOCK && e.kind == event::CLOSED
}

/// The interface's address changed (the level is `IF_INFO`).
pub(crate) fn address_changed(e: &Event) -> bool {
    e.sock == SESSION_SOCK && e.kind == event::ADDR
}

/// A stale edge of `sock`'s `kind` level — discarded BEFORE the level is read again, so an
/// edge raised after that read stays queued.
pub(crate) fn stale(sock: u32, kind: u8, e: &Event) -> bool {
    e.sock == sock && e.kind == kind
}

/// What a step does after its socket gave it nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// The level moved meanwhile: act again without parking.
    Again,
    /// Park until the socket's edge.
    Wait,
    /// Nothing will come: the stream is over (FIN, reset or an error).
    Over,
}

/// After a read took nothing: `readable` = the RX level read again.
pub(crate) fn after_empty_read(state: u32, error: u8, readable: usize) -> Next {
    if readable > 0 {
        Next::Again
    } else if error != 0 || state & (tcp::RX_EOF | tcp::RESET) != 0 {
        Next::Over
    } else {
        Next::Wait
    }
}

/// After a write placed nothing: `room` = a lease with room was read again.
pub(crate) fn after_full_write(state: u32, error: u8, room: bool) -> Next {
    if error != 0 || state & (tcp::RESET | tcp::TX_SHUT) != 0 {
        Next::Over
    } else if room {
        Next::Again
    } else {
        Next::Wait
    }
}

/// What a dialed socket's header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dial {
    Pending,
    Connected,
    /// The stack's status (`IO` for a reset or a FIN before the connection stood).
    Failed(u8),
}

pub(crate) fn dial_state(state: u32, error: u8) -> Dial {
    if error != 0 {
        Dial::Failed(error)
    } else if state & tcp::RESET != 0 {
        Dial::Failed(status::IO)
    } else if state & tcp::ESTABLISHED != 0 {
        Dial::Connected
    } else if state & tcp::RX_EOF != 0 {
        Dial::Failed(status::IO)
    } else {
        Dial::Pending
    }
}

#[inline]
pub(crate) fn is_valid_udp_payload_len(len: usize) -> bool {
    len <= UDP_PAYLOAD_MAX
}
