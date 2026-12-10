// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's TCP steps over THE client library (`nexus_net::client`, RFC-0105 §2).
//! Each step reads its socket's level and, when there is nothing, parks ONCE on the session's
//! event endpoint for that socket's edge (`READABLE|CLOSED|ERROR` for a read, `WRITABLE|…` for a
//! write, `CONNECTED|…` for a dial, `ACCEPTED` for an accept) — the retry loops and their
//! `WOULD_BLOCK` budgets of the v1 RPC are gone with it. Stale edges of a level are discarded
//! before the level is read again; other sockets' events stay queued.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: rules host-tested (`tests/reject_transport_validation.rs`); QEMU: the single-VM
//!   bring-up markers and the 2-VM session (`tools/os2vm.sh`)
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use nexus_net::client::{CallError, Listener, Session, Tcp, TcpOptions, Woke};
use nexus_net::layout::event;
use nexus_net::wire::{status, WireAddr};

use super::rules::{self, Dial, Next, ACCEPT_ENDS, DIAL_ENDS, READ_ENDS, WRITE_ENDS};

/// A dial status the stack never sends: the exchange itself failed (no answer / stack gone).
pub(crate) const DIAL_TRANSPORT: u8 = 0xfd;
/// A dial status the stack never sends: the answer broke the contract or could not be mapped.
pub(crate) const DIAL_PROTOCOL: u8 = 0xfe;

/// Parks until `sock` raises one of `kinds`. `Err` = the session ended or the stack is gone; an
/// `Ok` (an edge or `Rescan`) means: read the level again.
pub(crate) fn park(net: &mut Session, sock: u32, kinds: &[u8]) -> Result<(), ()> {
    match net.wait_for(|e| rules::ends(sock, kinds, e)) {
        Ok(Woke::Event(e)) if rules::session_closed(&e) => Err(()),
        Ok(_) => Ok(()),
        Err(_) => Err(()),
    }
}

/// The status a failed control op reports in the dial diagnostics.
pub(crate) fn call_status(err: CallError) -> u8 {
    match err {
        CallError::Status(s) => s,
        CallError::Transport | CallError::Closed => DIAL_TRANSPORT,
        CallError::Protocol | CallError::Memory => DIAL_PROTOCOL,
    }
}

/// Writes all of `data`, parking on `WRITABLE` whenever the lease is spent.
pub(crate) fn stream_write_all(net: &mut Session, s: &mut Tcp, data: &[u8]) -> Result<(), ()> {
    let sock = s.handle();
    let mut off = 0usize;
    while off < data.len() {
        net.discard(|e| rules::stale(sock, event::WRITABLE, e));
        let n = net.write(s, &data[off..]);
        off += n;
        if n > 0 {
            continue;
        }
        match rules::after_full_write(s.state(), s.error(), s.room().is_some()) {
            Next::Again => {}
            Next::Wait => park(net, sock, WRITE_ENDS)?,
            Next::Over => return Err(()),
        }
    }
    Ok(())
}

/// Fills all of `out`, parking on `READABLE` whenever the RX ring is empty.
pub(crate) fn stream_read_exact(net: &mut Session, s: &mut Tcp, out: &mut [u8]) -> Result<(), ()> {
    let sock = s.handle();
    let mut off = 0usize;
    while off < out.len() {
        net.discard(|e| rules::stale(sock, event::READABLE, e));
        let n = net.read(s, &mut out[off..]);
        off += n;
        if n > 0 {
            continue;
        }
        match rules::after_empty_read(s.state(), s.error(), s.readable()) {
            Next::Again => {}
            Next::Wait => park(net, sock, READ_ENDS)?,
            Next::Over => return Err(()),
        }
    }
    Ok(())
}

/// `TCP_CONNECT` to `ip:port`: the socket now, its `CONNECTED|ERROR` later ([`dial_state`]).
pub(crate) fn dial(net: &mut Session, ip: [u8; 4], port: u16) -> Result<Tcp, u8> {
    net.tcp_connect(WireAddr { ip, port }, TcpOptions::default()).map_err(call_status)
}

/// A dial's level, its stale `CONNECTED|ERROR` edges discarded first.
pub(crate) fn dial_state(net: &mut Session, s: &Tcp) -> Dial {
    let sock = s.handle();
    net.discard(|e| e.sock == sock && (e.kind == event::CONNECTED || e.kind == event::ERROR));
    rules::dial_state(s.state(), s.error())
}

/// Dials and parks until the connection stands; a failed one is closed.
pub(crate) fn tcp_connect(net: &mut Session, ip: [u8; 4], port: u16) -> Result<Tcp, u8> {
    let s = dial(net, ip, port)?;
    let sock = s.handle();
    loop {
        match dial_state(net, &s) {
            Dial::Connected => return Ok(s),
            Dial::Failed(st) => {
                close(net, s);
                return Err(st);
            }
            Dial::Pending => {}
        }
        if park(net, sock, DIAL_ENDS).is_err() {
            close(net, s);
            return Err(status::IO);
        }
    }
}

/// `TCP_LISTEN` on `ip:port` (backlog 1: the bus has one peer per listener).
pub(crate) fn tcp_listen(net: &mut Session, ip: [u8; 4], port: u16) -> Result<Listener, ()> {
    net.tcp_listen(WireAddr { ip, port }, 1, TcpOptions::default()).map_err(|_| ())
}

/// `TCP_ACCEPT`: `Ok(None)` = nothing established yet (`ACCEPTED` says when).
pub(crate) fn try_accept(net: &mut Session, l: &Listener) -> Result<Option<Tcp>, ()> {
    let lid = l.handle();
    net.discard(|e| rules::stale(lid, event::ACCEPTED, e));
    match net.tcp_accept(l) {
        Ok(Some((s, _peer))) => Ok(Some(s)),
        Ok(None) => Ok(None),
        Err(_) => Err(()),
    }
}

/// Parks until a connection is established on `l` and takes it.
pub(crate) fn tcp_accept(net: &mut Session, l: &Listener) -> Result<Tcp, ()> {
    loop {
        if let Some(s) = try_accept(net, l)? {
            return Ok(s);
        }
        park(net, l.handle(), ACCEPT_ENDS)?;
    }
}

/// `CLOSE` of a socket (its queued events go with it), then its mapping.
pub(crate) fn close(net: &mut Session, s: Tcp) {
    let _ = net.close(s.handle());
    drop(s);
}
