// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's UDP steps over THE client library (`nexus_net::client`, RFC-0105 §2):
//! datagrams ride the socket's record rings (`send_to`/`recv_from`); a receive that finds the
//! ring empty parks on the socket's `READABLE` edge instead of asking again. Discovery and the
//! QUIC selftest frames are bounded by `rules::UDP_PAYLOAD_MAX`.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: rules host-tested (`tests/reject_transport_validation.rs`); QEMU: discovery and
//!   QUIC selftest markers
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use nexus_net::client::{Session, Udp};
use nexus_net::layout::event;
use nexus_net::wire::{WireAddr, LOG2_MIN};

use super::rules::{self, UDP_ENDS};
use super::stream_io::park;

/// A datagram the bus took: sender address, sender port, length.
pub(crate) type Datagram = ([u8; 4], u16, usize);

/// `UDP_BIND` on `ip:port` with the smallest rings (the bus's datagrams are ≤ 256 bytes).
pub(crate) fn udp_bind(net: &mut Session, ip: [u8; 4], port: u16) -> Result<Udp, ()> {
    net.udp_bind(WireAddr { ip, port }, LOG2_MIN, LOG2_MIN).map_err(|_| ())
}

/// Queues one datagram to `ip:port` (a full TX ring is a failed send, as before).
pub(crate) fn udp_send_to(
    net: &Session,
    u: &mut Udp,
    ip: [u8; 4],
    port: u16,
    payload: &[u8],
) -> Result<(), ()> {
    if !rules::is_valid_udp_payload_len(payload.len()) {
        return Err(());
    }
    net.send_to(u, WireAddr { ip, port }, payload).map_err(|_| ())
}

/// The next datagram the socket holds that fits `out`; `Ok(None)` = the ring is empty. Call
/// [`forget_readable`] once before a drain (the level read that follows keeps later edges).
pub(crate) fn udp_try_recv(
    net: &Session,
    u: &mut Udp,
    out: &mut [u8],
) -> Result<Option<Datagram>, ()> {
    loop {
        match net.recv_from(u, out) {
            Ok(Some(d)) if d.len <= out.len() => return Ok(Some((d.from.ip, d.from.port, d.len))),
            // Longer than the bus's bound: dropped, like a malformed announce.
            Ok(Some(_)) => {}
            Ok(None) => return Ok(None),
            Err(_) => return Err(()),
        }
    }
}

/// Drops the socket's stale `READABLE` edges (before its ring is read again).
pub(crate) fn forget_readable(net: &mut Session, u: &Udp) {
    let sock = u.handle();
    net.discard(|e| rules::stale(sock, event::READABLE, e));
}

/// Parks until the socket holds a datagram that fits `out` and takes it.
pub(crate) fn udp_recv(net: &mut Session, u: &mut Udp, out: &mut [u8]) -> Result<Datagram, ()> {
    loop {
        forget_readable(net, u);
        if let Some(d) = udp_try_recv(net, u, out)? {
            return Ok(d);
        }
        park(net, u.handle(), UDP_ENDS)?;
    }
}
