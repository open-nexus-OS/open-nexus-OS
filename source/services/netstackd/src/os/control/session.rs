// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: sessions (RFC-0105 §2 "Session"): `OPEN` makes one for (kernel sender id, the
//! number in the header) — of the kind policyd gives that sender (`authz::admit_session`: a
//! full session, a status session, or none) — and answers on the client's event endpoint with
//! the session object;
//! `CLOSE_SESSION` and the bounds end one; `KICK` only wakes the stack. A session's end closes
//! every socket in it and nothing outside it.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/sessions.rs` (`test_reject_open_without_event_endpoint`,
//!   `test_reject_a_session_number_of_another_client`,
//!   `test_reject_kick_for_a_socket_of_another_session`, the bounds, the longest idle gives way)
//!
//! INVARIANTS:
//! - ≤ 4 sessions per identity, ≤ 32 in all. One more of an identity makes ITS longest-idle
//!   session give way (`CLOSED` on `SESSION_SOCK`, then closed); an identity never displaces
//!   another identity's session.
//! - A closed TCP socket leaves the reverse index at once; its library socket lingers only for
//!   its FIN or RST (bounded, `LINGER_MAX`).

use nexus_net::layout::{
    event, Event, EVENT_SLOTS, SESSIONS_MAX, SESSIONS_PER_IDENTITY, SESSION_SOCK,
};
use nexus_net::wire::{self, status, OpenAnswer};
use nexus_net_os::engine::{addr_words, NicId, TcpRef};
use nexus_net_os::TcpState;

use super::{Incoming, Outcome, Reply};
use crate::os::authz;
use crate::os::events::Events;
use crate::os::observability::{self, Stats};
use crate::os::state::{Kind, Linger, Phase, Session, Sock, Stack, Sys, LINGER_MAX, LINGER_NS};

impl<K: Sys> Stack<K> {
    /// `OPEN`: the moved capability is the client's event endpoint; the answer travels on it.
    pub(super) fn open(
        &mut self,
        now: u64,
        request: &Incoming<'_>,
        number: u32,
        body: &[u8],
    ) -> Outcome {
        let Some(endpoint) = request.cap else {
            // No event endpoint: no session, and nothing to answer on.
            self.counters.open_refused = self.counters.open_refused.wrapping_add(1);
            return Outcome::none();
        };
        let refused = if !body.is_empty() {
            Some(status::MALFORMED)
        } else if request.sender == 0 {
            // A session is keyed by the kernel's sender id: without one there is none.
            Some(status::DENY)
        } else {
            None
        };
        if let Some(status) = refused {
            return self.refuse_open(endpoint, number, status);
        }
        // Which kind of session this identity gets is policyd's answer, before anything of the
        // stack's state moves: no right, no session.
        let Self { sys, admitted, counters, marks, .. } = self;
        let sender = request.sender;
        let Some(kind) = authz::admit_session(sys, admitted, counters, marks, sender) else {
            return self.refuse_open(endpoint, number, status::DENY);
        };
        // The same pair again: the process restarted — its old session ends first.
        if let Some(si) = self.session_of(request.sender, number) {
            self.close_session(now, si, None);
        }
        let mine = self.sessions.iter().filter(|s| s.sender == request.sender).count();
        if mine >= SESSIONS_PER_IDENTITY || (mine > 0 && self.sessions.len() >= SESSIONS_MAX) {
            let victim = (0..self.sessions.len())
                .filter(|i| self.sessions[*i].sender == request.sender)
                .min_by_key(|i| self.sessions[*i].last_active);
            if let Some(victim) = victim {
                self.counters.evicted = self.counters.evicted.wrapping_add(1);
                let gave_way =
                    Event { kind: event::CLOSED, flags: 0, sock: SESSION_SOCK, a: 0, b: 0 };
                self.close_session(now, victim, Some(gave_way));
            }
        }
        if self.sessions.len() >= SESSIONS_MAX {
            return self.refuse_open(endpoint, number, status::NO_BUFS);
        }
        let Some(events) = Events::new(endpoint) else {
            return self.refuse_open(endpoint, number, status::NO_BUFS);
        };
        self.epochs = self.epochs.wrapping_add(1);
        let mut session = Session::new((sender, number), kind, self.epochs, self.ops, events);
        // `max_sockets` is the kind as a client reads it: 64, or 0 for a status session.
        let answer = OpenAnswer {
            session: number,
            status: status::OK,
            slots: EVENT_SLOTS as u16,
            max_sockets: session.max_sockets(),
        };
        if !self.sys.open_answer(endpoint, &answer.encode(), Some(session.events.object())) {
            self.counters.open_refused = self.counters.open_refused.wrapping_add(1);
            self.sys.close(endpoint);
            return Outcome::taken();
        }
        match kind {
            // An address is a level: a session opened after it was set hears it as its first
            // edge.
            Kind::Full => {
                for nic in NicId::ALL {
                    let Some(state) = self.engine.addr(nic) else { continue };
                    let (a, b) = addr_words(nic, &state, true);
                    let flags = self.addr_cause_now(nic);
                    let event = Event { kind: event::ADDR, flags, sock: SESSION_SOCK, a, b };
                    session.events.push(event);
                }
            }
            // A status session hears every interface's status as it is now, and no address.
            Kind::Status => {
                self.publish_status();
                for nic in NicId::ALL {
                    session.events.push(self.status_event(nic));
                }
            }
        }
        self.sessions.push(session);
        if !self.marks.facade_up {
            self.marks.facade_up = true;
            self.sys.line("netstackd: facade up");
        }
        Outcome::taken()
    }

    fn refuse_open(&mut self, endpoint: u32, number: u32, status: u8) -> Outcome {
        self.counters.open_refused = self.counters.open_refused.wrapping_add(1);
        let answer = OpenAnswer { session: number, status, slots: 0, max_sockets: 0 };
        let _ = self.sys.open_answer(endpoint, &answer.encode(), None);
        self.sys.close(endpoint);
        Outcome::taken()
    }

    /// `KICK`: the wake is the frame itself (the turn that follows reads every socket's own
    /// words). A kick for a session the sender does not hold changes nothing and is counted.
    pub(super) fn kick(&mut self, sender: u64, number: u32) {
        match self.session_of(sender, number) {
            Some(si) => self.sessions[si].last_active = self.ops,
            None => {
                self.counters.foreign_session = self.counters.foreign_session.wrapping_add(1);
            }
        }
    }

    /// `CLOSE_SESSION`.
    pub(super) fn close_session_op(&mut self, now: u64, si: usize, body: &[u8]) -> Reply {
        if !body.is_empty() {
            return self.malformed(wire::OP_CLOSE_SESSION, status::MALFORMED);
        }
        self.close_session(now, si, None);
        let line = observability::stats(&self.stats());
        self.sys.line(&line);
        Reply::status(wire::OP_CLOSE_SESSION, status::OK)
    }

    /// Ends session `si`: `last` (if any) is its final event, then every socket goes, then the
    /// event endpoint. Session indexes are not stable across this call.
    pub(crate) fn close_session(&mut self, now: u64, si: usize, last: Option<Event>) {
        if si >= self.sessions.len() {
            return;
        }
        let mut session = self.sessions.swap_remove(si);
        if let Some(event) = last {
            session.events.push(event);
            self.sys.notify(session.events.endpoint);
        }
        for place in session.socks.iter_mut() {
            if let Some(entry) = place.take() {
                self.drop_sock(now, session.sender, entry.sock);
            }
        }
        // A ping still out ends in the engine; its result finds no record and is dropped.
        self.pings.retain(|p| p.epoch != session.epoch);
        // A name query still out dies with its session (its slot in the library is freed).
        for q in self.resolves.iter().filter(|q| q.epoch == session.epoch) {
            self.engine.resolve_cancel(q.tag);
        }
        self.resolves.retain(|q| q.epoch != session.epoch);
        self.sys.close(session.events.endpoint);
    }

    /// Closes what a socket of `sender` holds in the engine.
    pub(crate) fn drop_sock(&mut self, now: u64, sender: u64, sock: Sock) {
        match sock {
            Sock::Tcp(tcp) => self.release_tcp(now, sender, tcp.r, &tcp.phase),
            Sock::Listener(listener) => {
                for place in &listener.places {
                    self.release_tcp(now, sender, place.r, &place.phase);
                }
            }
            Sock::Udp(udp) => {
                self.owners.clear_udp(udp.id);
                let _ = self.engine.udp_close(udp.id);
            }
        }
    }

    /// A TCP socket nobody names any more. A connection that still stands is reset — or, when
    /// its client asked for FIN, given [`LINGER_NS`] to finish — before its library socket and
    /// object go; the turn's sweep closes it. Until then the object counts against `sender`'s
    /// sessions (`budget::held`).
    pub(crate) fn release_tcp(&mut self, now: u64, sender: u64, r: TcpRef, phase: &Phase) {
        self.owners.clear_tcp(r);
        let quiet = matches!(
            self.engine.tcp_state(r),
            None | Some(TcpState::Closed | TcpState::Listen | TcpState::TimeWait)
        );
        if quiet {
            let _ = self.engine.tcp_close(r);
            return;
        }
        if self.lingering.len() >= LINGER_MAX {
            self.counters.linger_dropped = self.counters.linger_dropped.wrapping_add(1);
            let _ = self.engine.tcp_close(r);
            return;
        }
        let graceful = phase.shut && !phase.reset;
        if !graceful {
            let _ = self.engine.tcp_abort(r);
        }
        let until = now.saturating_add(LINGER_NS);
        self.lingering.push(Linger { r, sender, until, aborted: !graceful });
        if graceful {
            self.note_deadline(until);
        }
    }

    /// The counters as the stats line reports them.
    pub fn stats(&self) -> Stats {
        let tcp = self.engine.tcp_counters();
        let copies = self.engine.copies();
        let c = &self.counters;
        Stats {
            sessions: self.sessions.len(),
            tcp_rx: tcp.rx_bytes,
            tcp_tx: tcp.tx_bytes,
            tx_moved: tcp.tx_moved,
            udp_rx_copies: copies.rx,
            udp_tx_copies: copies.tx,
            denied: c.denied,
            foreign: c.foreign_session.wrapping_add(c.foreign_socket),
            malformed: c.malformed.wrapping_add(c.unknown_frames),
            overflow: self.sessions.iter().fold(0, |n, s| n.wrapping_add(s.events.overflow())),
            unsolicited: self.engine.udp_unsolicited(),
            smaller: c.smaller,
        }
    }
}
