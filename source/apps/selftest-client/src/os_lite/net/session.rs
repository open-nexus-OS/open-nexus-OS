// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the net phase's ONE socket contract v2 session (RFC-0105 §2) and the waits every
//! net probe shares. `Net::wait_for` is one waitset over the session's event endpoint and the
//! harness's FAIL-witness timer (`settings_watch::probe_timer`, the one bind site): the event,
//! or the witness fires. Before a level is read again its stale edges are discarded, so an edge
//! raised after the read is the one awaited. No yield, no retry, no private wire.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU marker ladder via `just test-os` (every net probe); the client library's
//!   host tests (`nexus_net::client`).
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use nexus_ipc::timer::NotifyTimer;
use nexus_net::client::{Session, Tcp, TcpOptions, Waiter, Woke};
use nexus_net::layout::{event, Event};
use nexus_net::wire::WireAddr;
use nexus_service_topology::slots::selftest_client::{NET_EVENTS, REPLY};

use crate::os_lite::ipc::clients::cached_netstackd_client;
use crate::os_lite::settings_watch::probe_timer;

/// The harness's session number (one session per boot).
const SESSION_NUMBER: u32 = 1;
/// The FAIL witness of one awaited step.
pub(crate) const STEP_MS: u64 = 3_000;

/// What a reader finds after a read that gave nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// Bytes were there before a wait began.
    Ready,
    /// Bytes, or the stream's end, came while waiting.
    Woke,
    /// The peer ended the stream and everything is read.
    End,
    /// The connection failed, or the witness fired.
    Broken,
}

/// The net phase's session, its FAIL-witness timer and the waitset over both.
pub(crate) struct Net {
    pub(crate) session: Session,
    timer: NotifyTimer,
    waiter: Waiter,
}

impl Net {
    /// Opens the session (the answer arrives on `NET_EVENTS`) and binds the witness.
    ///
    /// `OPEN` moves the event endpoint's SEND right to netstackd. The selftest opens a session
    /// more than once per boot (the net phase, then node B's intruder burst in the 2-VM lane),
    /// so it moves a CLONE and keeps the declared slot for the next open; a failed open closes
    /// the clone again.
    pub(crate) fn open() -> Option<Self> {
        let net_send = cached_netstackd_client().ok()?.slots().0;
        let send = nexus_abi::cap_clone(NET_EVENTS.send).ok()?;
        let events = nexus_service_topology::SlotPair::new(send, NET_EVENTS.recv);
        let session = match Session::open(net_send, REPLY, events, SESSION_NUMBER) {
            Ok(s) => s,
            Err(_) => {
                let _ = nexus_abi::cap_close(send);
                return None;
            }
        };
        let timer = probe_timer().ok()?;
        let waiter = session.waiter(&[timer.recv_slot()]).ok()?;
        Some(Self { session, timer, waiter })
    }

    /// Releases the witness and the waitset and closes the session (every socket in it).
    pub(crate) fn finish(self) {
        self.waiter.close();
        self.timer.close();
        let _ = self.session.close_session();
    }

    /// The next event `want` accepts, or `None` once the witness fired (`ms`) or the session
    /// broke. Events it does not accept stay queued.
    pub(crate) fn wait_for(
        &mut self,
        ms: u64,
        mut want: impl FnMut(&Event) -> bool,
    ) -> Option<Event> {
        self.timer.arm_in(ms.saturating_mul(1_000_000));
        let got = loop {
            match self.session.wait_any(&self.waiter, &mut want) {
                Ok(Woke::Event(e)) => break Some(e),
                // Lost events cannot be awaited: the witness decides.
                Ok(Woke::Rescan) => {}
                Ok(Woke::Member(_)) => {
                    // A fire is the bound; the kernel's EOF latch is spurious.
                    if self.timer.drain() {
                        break None;
                    }
                }
                Err(_) => break None,
            }
        };
        self.timer.disarm();
        let _ = self.timer.drain();
        got
    }

    /// The next event of socket `sock` whose kind is in `kinds`.
    pub(crate) fn wait_sock(&mut self, sock: u32, kinds: &[u8]) -> Option<Event> {
        self.wait_sock_for(STEP_MS, sock, kinds)
    }

    fn wait_sock_for(&mut self, ms: u64, sock: u32, kinds: &[u8]) -> Option<Event> {
        self.wait_for(ms, |e| e.sock == sock && kinds.contains(&e.kind))
    }

    /// Connects and waits for `CONNECTED` (an `ERROR`/`CLOSED` or the witness = `None`).
    pub(crate) fn connect(&mut self, to: WireAddr) -> Option<Tcp> {
        self.connect_with(to, TcpOptions::default())
    }

    /// [`Self::connect`] with explicit options (the bench's request/reply blocks set NODELAY).
    pub(crate) fn connect_with(&mut self, to: WireAddr, opts: TcpOptions) -> Option<Tcp> {
        let s = self.session.tcp_connect(to, opts).ok()?;
        let up = [event::CONNECTED, event::ERROR, event::CLOSED];
        match self.wait_sock(s.handle(), &up) {
            Some(e) if e.kind == event::CONNECTED => Some(s),
            _ => {
                self.close(s);
                None
            }
        }
    }

    /// Writes all of `data`, waiting for `WRITABLE` whenever the lease is used up.
    pub(crate) fn write_all(&mut self, s: &mut Tcp, data: &[u8]) -> bool {
        let h = s.handle();
        let mut done = 0;
        while done < data.len() {
            done += self.session.write(s, &data[done..]);
            if done == data.len() {
                break;
            }
            // Stale edges go BEFORE the level is read; an edge raised after it is kept.
            self.session.discard(|e| e.sock == h && e.kind == event::WRITABLE);
            if s.room().is_some() {
                continue;
            }
            let woke = self.wait_sock(h, &[event::WRITABLE, event::CLOSED, event::ERROR]);
            if woke.is_none_or(|e| e.kind != event::WRITABLE) {
                return false;
            }
        }
        self.session.discard(|e| e.sock == h && e.kind == event::WRITABLE);
        true
    }

    /// Waits up to `ms` for more of `s`, whose last read gave nothing.
    pub(crate) fn arrival(&mut self, s: &Tcp, ms: u64) -> Arrival {
        let h = s.handle();
        // Stale edges go before the level is read again; one raised after it is kept.
        self.session.discard(|e| e.sock == h && e.kind == event::READABLE);
        if s.readable() > 0 {
            return Arrival::Ready;
        }
        if s.finished() {
            return Arrival::End;
        }
        match self.wait_sock_for(ms, h, &[event::READABLE, event::CLOSED, event::ERROR]) {
            Some(e) if e.kind != event::ERROR => Arrival::Woke,
            _ => Arrival::Broken,
        }
    }

    /// Reads exactly `out.len()` bytes (`Some(true)`), or end-of-stream came first
    /// (`Some(false)`); `None` = the witness fired.
    pub(crate) fn read_exact(&mut self, s: &mut Tcp, out: &mut [u8]) -> Option<bool> {
        let h = s.handle();
        let mut have = 0;
        while have < out.len() {
            have += self.session.read(s, &mut out[have..]);
            if have == out.len() {
                break;
            }
            self.session.discard(|e| e.sock == h && e.kind == event::READABLE);
            if s.readable() > 0 {
                continue;
            }
            if s.finished() {
                return Some(false);
            }
            let e = self.wait_sock(h, &[event::READABLE, event::CLOSED, event::ERROR])?;
            if e.kind != event::READABLE && s.readable() == 0 {
                return Some(false);
            }
        }
        self.session.discard(|e| e.sock == h && e.kind == event::READABLE);
        Some(true)
    }

    /// `true` once the peer ended the stream (FIN or reset) before any byte came.
    pub(crate) fn closed_by_peer(&mut self, s: &mut Tcp) -> bool {
        let mut one = [0u8; 1];
        matches!(self.read_exact(s, &mut one), Some(false))
    }

    /// FIN, then the socket leaves the session (its queued events with it).
    pub(crate) fn close(&mut self, s: Tcp) {
        let _ = self.session.shutdown(s.handle());
        let _ = self.session.close(s.handle());
    }
}
