// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The data plane per open exposure, driven by socket contract v2 events (RFC-0105
//! §2): the NIC-facing listener (`0.0.0.0:<port>` — the ONE `address = "any"` bind the grammar
//! allows), and per accepted peer one link to its loopback backend. `ACCEPTED` → `TCP_ACCEPT`
//! → admission on the peer address of the accept reply (the stack's library socket, never a
//! byte of the peer) → CIDR allow-list → token bucket → `TCP_CONNECT` to the backend →
//! `CONNECTED` → proxy: `READABLE(a)` moves a's RX window into b's lease and commits; no room
//! → a is not read until `WRITABLE(b)`. `CLOSED`/`ERROR` on either side closes the pair. A
//! refused backend dial closes the peer (no retry). Each refusal is a labelled marker and a
//! counter. `Woke::Rescan` (events lost to the client's view) re-reads every level.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! TEST_COVERAGE: QEMU (`ingressd: port open|deny`, `SELFTEST: ingress allow|cidr deny|rate ok`);
//!   the admission core (`intent`, `cidr`, `rate`) and the window forward
//!   (`nexus_net::client::stream`) host-tested

use alloc::boxed::Box;

use nexus_metrics::deny_counter::DenyCounter;
use nexus_net::client::{Listener, Session, Tcp, TcpOptions};
use nexus_net::layout::{event, Event};
use nexus_net::wire::{WireAddr, BACKLOG_MAX};
use nexus_service_topology::slots::ingressd;

use crate::forward::MAX_LINKS_PER_EXPOSE;
use crate::intent::{Registry, MAX_OPEN_EXPOSURES};
use crate::table::{ExposeEntry, Proto};
use crate::wire::Reason;

use super::print::Line;

/// Loopback backends only (RFC-0092 §3).
const BACKEND_IP: [u8; 4] = [127, 0, 0, 1];
/// Socket buffers of a forwarded connection: 2^14 bytes each way.
const LINK_LOG2: u8 = 14;

/// The stack refused an op the gateway asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NetRefused;

/// One forwarded connection.
struct Link {
    peer: Tcp,
    backend: Tcp,
    /// `CONNECTED` seen on the backend: bytes may cross.
    up: bool,
}

struct Exposure {
    entry: ExposeEntry,
    listener: Listener,
    links: [Option<Link>; MAX_LINKS_PER_EXPOSE],
    backend_down_logged: bool,
}

/// Which side of a link an event names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Peer,
    Backend,
}

/// One slot per table entry (the registry's index space) + the refusal counter
/// (`ingress_denies_total{subject}`, flushed to metricsd ≤ 1/s).
pub(crate) struct Gateway {
    slots: [Option<Box<Exposure>>; MAX_OPEN_EXPOSURES],
    denies: DenyCounter,
}

fn opts() -> TcpOptions {
    TcpOptions { rx_log2: LINK_LOG2, tx_log2: LINK_LOG2, ..TcpOptions::default() }
}

/// FIN, then the socket leaves the session (its mapping drops with the value).
fn end(net: &mut Session, s: Tcp) {
    let _ = net.shutdown(s.handle());
    let _ = net.close(s.handle());
}

impl Gateway {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_OPEN_EXPOSURES],
            denies: DenyCounter::new("ingress_denies_total", ingressd::METRICSD.send),
        }
    }

    /// Records one refusal attributed to `subject` and prints its marker.
    pub(crate) fn deny(&mut self, subject: u64, reason: Reason, now_ns: u64) {
        self.denies.note(subject, now_ns);
        Line::prefixed("deny (reason=").push_str(reason.label()).push(b")").emit_raw();
    }

    /// Binds the NIC-facing listener for `entry` (idempotent).
    pub(crate) fn open(
        &mut self,
        net: &mut Session,
        idx: usize,
        entry: &ExposeEntry,
    ) -> Result<(), NetRefused> {
        let Some(slot) = self.slots.get_mut(idx) else { return Err(NetRefused) };
        if slot.is_some() {
            return Ok(());
        }
        // The UDP data plane is TASK-0323: a UDP intent is refused honestly (`port open FAIL`,
        // `STATUS_DENY reason=limit`) — never a TCP listener wearing a udp label.
        if entry.proto != Proto::Tcp {
            return Err(NetRefused);
        }
        let at = WireAddr { ip: [0, 0, 0, 0], port: entry.port };
        let listener = net.tcp_listen(at, BACKLOG_MAX, opts()).map_err(|_| NetRefused)?;
        *slot = Some(Box::new(Exposure {
            entry: *entry,
            listener,
            links: [const { None }; MAX_LINKS_PER_EXPOSE],
            backend_down_logged: false,
        }));
        Ok(())
    }

    /// Closes the exposure: its links, then its listener.
    pub(crate) fn close(&mut self, net: &mut Session, idx: usize) {
        let Some(exp) = self.slots.get_mut(idx).and_then(Option::take) else { return };
        let Exposure { listener, links, .. } = *exp;
        for link in links.into_iter().flatten() {
            end(net, link.peer);
            end(net, link.backend);
        }
        let _ = net.close(listener.handle());
    }

    /// Every queued event of the session, then a rescan when events may have been lost.
    pub(crate) fn on_events<const N: usize>(
        &mut self,
        net: &mut Session,
        reg: &mut Registry<'_, N>,
        now_ns: u64,
    ) {
        while let Ok(Some(e)) = net.next_event() {
            self.on_event(net, reg, e, now_ns);
        }
        if net.take_rescan() {
            self.rescan(net, reg, now_ns);
        }
    }

    fn on_event<const N: usize>(
        &mut self,
        net: &mut Session,
        reg: &mut Registry<'_, N>,
        e: Event,
        now_ns: u64,
    ) {
        if e.kind == event::ACCEPTED {
            if let Some(idx) = self.exposure_of_listener(e.sock) {
                self.accept_all(net, reg, idx, now_ns);
            }
            return;
        }
        let Some((idx, li, side)) = self.link_of(e.sock) else { return };
        match e.kind {
            event::CONNECTED if side == Side::Backend => {
                if let Some(link) = self.link_mut(idx, li) {
                    link.up = true;
                }
                self.pump(net, idx, li);
            }
            event::READABLE | event::WRITABLE => self.pump(net, idx, li),
            event::CLOSED | event::ERROR => {
                // What the closing side still holds crosses first; then the pair ends.
                self.pump(net, idx, li);
                self.drop_link(net, idx, li);
            }
            _ => {}
        }
    }

    fn exposure_of_listener(&self, sock: u32) -> Option<usize> {
        self.slots.iter().position(|s| s.as_ref().is_some_and(|e| e.listener.handle() == sock))
    }

    fn link_of(&self, sock: u32) -> Option<(usize, usize, Side)> {
        for (idx, exp) in self.slots.iter().enumerate() {
            let Some(exp) = exp else { continue };
            for (li, link) in exp.links.iter().enumerate() {
                match link {
                    Some(l) if l.peer.handle() == sock => return Some((idx, li, Side::Peer)),
                    Some(l) if l.backend.handle() == sock => return Some((idx, li, Side::Backend)),
                    _ => {}
                }
            }
        }
        None
    }

    fn link_mut(&mut self, idx: usize, li: usize) -> Option<&mut Link> {
        self.slots.get_mut(idx)?.as_deref_mut()?.links.get_mut(li)?.as_mut()
    }

    /// Bytes cross both ways as far as the windows and leases allow; a finished side ends
    /// the pair once nothing it held is left to cross.
    fn pump(&mut self, net: &mut Session, idx: usize, li: usize) {
        let Some(link) = self.link_mut(idx, li) else { return };
        if !link.up {
            return;
        }
        let _ = net.forward(&mut link.peer, &mut link.backend);
        let _ = net.forward(&mut link.backend, &mut link.peer);
        if link.peer.finished() || link.backend.finished() {
            self.drop_link(net, idx, li);
        }
    }

    fn drop_link(&mut self, net: &mut Session, idx: usize, li: usize) {
        let taken =
            self.slots.get_mut(idx).and_then(|s| s.as_deref_mut()).and_then(|e| e.links[li].take());
        if let Some(link) = taken {
            end(net, link.peer);
            end(net, link.backend);
        }
    }

    /// `TCP_ACCEPT` until the listener has nothing established (at most its backlog).
    fn accept_all<const N: usize>(
        &mut self,
        net: &mut Session,
        reg: &mut Registry<'_, N>,
        idx: usize,
        now_ns: u64,
    ) {
        for _ in 0..BACKLOG_MAX {
            let Some(exp) = self.slots.get(idx).and_then(|s| s.as_deref()) else { return };
            let listener = exp.listener;
            match net.tcp_accept(&listener) {
                Ok(Some((peer, addr))) => {
                    if let Err(reason) = self.admit(net, reg, idx, peer, addr, now_ns) {
                        let subject = self.slots[idx].as_ref().map_or(0, |e| e.entry.subject_id);
                        self.deny(subject, reason, now_ns);
                    }
                }
                Ok(None) | Err(_) => return,
            }
        }
    }

    /// Admission of one accepted peer; `Err(reason)` = refused (the peer is closed here).
    fn admit<const N: usize>(
        &mut self,
        net: &mut Session,
        reg: &mut Registry<'_, N>,
        idx: usize,
        peer: Tcp,
        addr: Option<WireAddr>,
        now_ns: u64,
    ) -> Result<(), Reason> {
        // The peer the stack's library holds; an unattributable one is refused.
        let verdict = match addr {
            Some(a) => reg.admit_peer(idx, a.ip, now_ns),
            None => Err(Reason::Identity),
        };
        let Some(exp) = self.slots.get_mut(idx).and_then(|s| s.as_deref_mut()) else {
            end(net, peer);
            return Ok(());
        };
        let free = match (verdict, exp.links.iter().position(Option::is_none)) {
            (Ok(()), Some(free)) => free,
            (Ok(()), None) => {
                end(net, peer);
                return Err(Reason::Limit);
            }
            (Err(reason), _) => {
                end(net, peer);
                return Err(reason);
            }
        };
        let to = WireAddr { ip: BACKEND_IP, port: exp.entry.backend };
        match net.tcp_connect(to, opts()) {
            Ok(backend) => {
                exp.links[free] = Some(Link { peer, backend, up: false });
            }
            Err(_) => {
                // Backend down: the accepted connection closes, the exposure stays open
                // (RFC-0092 failure model). Logged once per exposure.
                end(net, peer);
                if !exp.backend_down_logged {
                    exp.backend_down_logged = true;
                    Line::prefixed("backend down (port=")
                        .push_dec(u64::from(exp.entry.port))
                        .push(b", backend=")
                        .push_dec(u64::from(exp.entry.backend))
                        .push(b")")
                        .emit_raw();
                }
            }
        }
        Ok(())
    }

    /// Events may be lost to this client's view: accept what waits, move what the windows
    /// hold, end what finished.
    fn rescan<const N: usize>(
        &mut self,
        net: &mut Session,
        reg: &mut Registry<'_, N>,
        now_ns: u64,
    ) {
        for idx in 0..MAX_OPEN_EXPOSURES {
            if self.slots[idx].is_none() {
                continue;
            }
            self.accept_all(net, reg, idx, now_ns);
            for li in 0..MAX_LINKS_PER_EXPOSE {
                if let Some(link) = self.link_mut(idx, li) {
                    // A backend whose connection stands is up, whatever event was lost.
                    link.up |= link.backend.state() & nexus_net::layout::tcp::ESTABLISHED != 0;
                }
                self.pump(net, idx, li);
            }
        }
    }
}
