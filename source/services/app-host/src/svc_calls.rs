// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a DSL effect's service call, sent without waiting (TASK-0367 P5, architect decision
//! `build/agents/arch-lane-l-finish-2026-12-07.md` §4). The UI thread hands a request here and
//! goes on; the reply comes back on the app's one `@reply` inbox, a member of the loop's
//! waitset, and resumes the effect plan that asked. This module is the order of things and
//! does no I/O: the probe sends and receives, this decides what goes out next and which call a
//! reply ends — so the rules are tested on the host.
//!
//! The rules:
//! - **One call in flight per service.** A reply names no call (the services' wires carry no
//!   correlation id); the kernel stamps who sent it. With one call out per service, the sender
//!   names the call. The rest wait here, in the order they were asked.
//! - **A reply is accepted only from a service a call is in flight to** — matched by the
//!   kernel-stamped sender id, never by a payload field; any other is refused and dropped.
//! - **A full queue is backpressure**: the call stays first in its service's line for the next
//!   pass. A service that is gone ends the call with an error at once.
//! - Bounded by the program: a plan waits on at most one call, and a newer trigger of the same
//!   event case cancels the older plan in the runtime — whose late reply then resumes nothing.
//! - **A waiting exchange starts only while the table is idle** (no call in flight,
//!   [`Calls::idle`]): it takes the FIRST message on the shared inbox, so with a call out it
//!   could take that call's reply as its own and the call would never end. A wait that finds
//!   calls out is deferred; work that must still happen is owed here ([`Calls::owe`]) and handed
//!   out when the table is idle again ([`Calls::due`]) — on the reply that empties it, never on
//!   a timer.
//! - **A chain is one call of several legs** ([`Chain`], RFC-0138: prove a password, then use
//!   the grant). An ended leg hands out the next one — another request, maybe another service —
//!   before the plan resumes; every leg stands in its service's line like a call, and its reply
//!   is taken from that service only. A chain whose plan no longer waits gets no further leg.
//!   A leg's request is overwritten when it is dropped: sent, ended or thrown away.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: `svc_calls_tests.rs` (host)

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use zeroize::Zeroizing;

/// One request of a chain: where it goes, the kernel id that must answer it, and its bytes —
/// overwritten when dropped, they may carry a password or a grant.
pub(crate) struct Leg {
    pub slot: u32,
    pub sid: u64,
    pub req: Zeroizing<Vec<u8>>,
}

/// What a chain does with the reply to its leg.
pub(crate) enum Step {
    /// Its next leg.
    Leg(Leg),
    /// It is over: its result is in the chain.
    Done,
}

/// A call of several legs. The table holds it while a leg is out and hands it back when it is
/// over; what it keeps between its legs it wipes when dropped.
pub(crate) trait Chain {
    /// The reply to the leg that was out (`None`: the service was gone).
    fn step(&mut self, reply: Option<&[u8]>) -> Step;

    /// The chain as itself again, for the one who made it.
    fn into_any(self: Box<Self>) -> Box<dyn core::any::Any>;
}

/// What a request in the table belongs to.
enum Fin<F> {
    Call(F),
    /// A chain and the ticket of the plan that waits for it.
    Chain(u64, Box<dyn Chain>),
}

/// What a send of a request did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    /// The request is on its way; its reply ends the call.
    Out,
    /// The service's queue is full: try again on the next pass.
    Full,
    /// No service receives there any more: the call ends with an error.
    Gone,
}

/// A call waiting to go out.
struct Waiting<F> {
    slot: u32,
    sid: u64,
    req: Zeroizing<Vec<u8>>,
    finish: Fin<F>,
}

/// A call whose reply is awaited.
struct Flight<F> {
    sid: u64,
    finish: Fin<F>,
}

/// A call that ended: what decodes its reply, and the reply (`None`: the service was gone, the
/// call's `Err` arm runs).
pub(crate) struct Ended<F> {
    pub finish: F,
    pub reply: Option<Vec<u8>>,
}

/// Work a waiting exchange put off because calls were in flight on the inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Owe {
    /// The clock's minute tick (its timer is disarmed while it is owed).
    Tick,
    /// The app record, written because the window was hidden.
    SaveHidden,
    /// The app record, written because the compositor died.
    SaveCompositor,
    /// The focused field's copy chord (the selection is read when it runs).
    Copy,
    /// The focused field's cut chord.
    Cut,
    /// The focused field's paste chord (inserted at the caret when it runs).
    Paste,
}

impl Owe {
    const fn bit(self) -> u8 {
        match self {
            Self::Tick => 1,
            Self::SaveHidden => 2,
            Self::SaveCompositor => 4,
            Self::Copy => 8,
            Self::Cut => 16,
            Self::Paste => 32,
        }
    }
}

/// The owed work [`Calls::due`] hands over — each kind once, however often it was owed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Due(u8);

impl Due {
    /// Whether `work` is due now.
    pub(crate) const fn has(self, work: Owe) -> bool {
        self.0 & work.bit() != 0
    }
}

/// What a reply read at a window's close is (the process ends right after).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseReply {
    /// It ended a call in flight (dropped: nothing resumes any more).
    Flight,
    /// The answer the close waits for.
    Ours,
    /// From a sender with no call in flight and not the one waited on: dropped.
    Stray,
}

/// The app's service calls: those waiting to go out and those in flight. `F` is what decodes a
/// reply into the effect's value (the host's own description of each call).
pub(crate) struct Calls<F> {
    waiting: VecDeque<Waiting<F>>,
    flight: Vec<Flight<F>>,
    /// A call was asked since the last pump: the loop sends before it sleeps.
    fresh: bool,
    /// The owed work ([`Owe`] bits), handed out when the table is idle.
    owed: u8,
    /// The chains that are over, by their plan's ticket ([`Calls::chains_over`]).
    over: Vec<(u64, Box<dyn Chain>)>,
}

impl<F> Calls<F> {
    pub(crate) const fn new() -> Self {
        Self {
            waiting: VecDeque::new(),
            flight: Vec::new(),
            fresh: false,
            owed: 0,
            over: Vec::new(),
        }
    }

    /// Takes a chain for the plan waiting on `ticket`, with its first leg. Nothing is sent
    /// here: [`Calls::pump`] sends.
    pub(crate) fn ask_chain(&mut self, ticket: u64, first: Leg, chain: Box<dyn Chain>) {
        self.line_up(first, ticket, chain);
    }

    fn line_up(&mut self, leg: Leg, ticket: u64, chain: Box<dyn Chain>) {
        let Leg { slot, sid, req } = leg;
        self.waiting.push_back(Waiting { slot, sid, req, finish: Fin::Chain(ticket, chain) });
        self.fresh = true;
    }

    /// The chain's leg ended with `reply`: its next leg stands in line, or the chain is over.
    fn onward(&mut self, ticket: u64, mut chain: Box<dyn Chain>, reply: Option<&[u8]>) {
        match chain.step(reply) {
            Step::Leg(leg) => self.line_up(leg, ticket, chain),
            Step::Done => self.over.push((ticket, chain)),
        }
    }

    /// A reply from `sid`, for a chain: `false` when no chain's leg is in flight to that service
    /// (the reply may end a call, [`Calls::answer`]). The chain goes on only while `alive` says
    /// its plan still waits — a cancelled plan's chain is dropped here, with what it held.
    pub(crate) fn chain_answer(
        &mut self,
        sid: u64,
        reply: &[u8],
        alive: impl FnOnce(u64) -> bool,
    ) -> bool {
        let at = self
            .flight
            .iter()
            .position(|f| sid != 0 && f.sid == sid && matches!(f.finish, Fin::Chain(..)));
        let Some(at) = at else { return false };
        if let Fin::Chain(ticket, chain) = self.flight.swap_remove(at).finish {
            if alive(ticket) {
                self.onward(ticket, chain, Some(reply));
            }
        }
        true
    }

    /// The chains that came to their end since the last ask, each with its plan's ticket.
    pub(crate) fn chains_over(&mut self) -> Vec<(u64, Box<dyn Chain>)> {
        core::mem::take(&mut self.over)
    }

    /// No call is in flight: the inbox can hold only an answer nobody owes — a waiting exchange
    /// may start now, and only now. Calls still waiting to go out do not matter: nothing is
    /// sent while the UI thread waits.
    pub(crate) fn idle(&self) -> bool {
        self.flight.is_empty()
    }

    /// `work` was put off because the table was not idle: [`Calls::due`] hands it out once.
    pub(crate) fn owe(&mut self, work: Owe) {
        self.owed |= work.bit();
    }

    /// The owed work, taken — but only while the table is idle; nothing while a call is out.
    pub(crate) fn due(&mut self) -> Due {
        if !self.idle() {
            return Due(0);
        }
        Due(core::mem::take(&mut self.owed))
    }

    /// A reply from `sid` read while a close waits for the answer of the service `want` (the
    /// process ends after it). A call in flight to `sid` ends first — a service answers its
    /// calls in order, so with a call out to `want` its reply comes before the close's own.
    pub(crate) fn close_reply(&mut self, sid: u64, want: u64) -> CloseReply {
        if sid == 0 {
            return CloseReply::Stray;
        }
        if let Some(at) = self.flight.iter().position(|f| f.sid == sid) {
            drop(self.flight.swap_remove(at));
            return CloseReply::Flight;
        }
        if sid == want {
            CloseReply::Ours
        } else {
            CloseReply::Stray
        }
    }

    /// Takes a call to the service whose SEND sits in `slot` and whose kernel id is `sid`.
    /// Nothing is sent here: [`Calls::pump`] sends.
    pub(crate) fn ask(&mut self, slot: u32, sid: u64, req: Vec<u8>, finish: F) {
        let (req, finish) = (Zeroizing::new(req), Fin::Call(finish));
        self.waiting.push_back(Waiting { slot, sid, req, finish });
        self.fresh = true;
    }

    /// Sends what may go out: the first waiting call of each service that has none in flight,
    /// in the order asked. A full queue keeps the call (and its service's later ones) for the
    /// next pass; a gone service ends the call into `ended` with no reply — a chain's leg into
    /// the chain, whose next leg (if it has one) goes out in this same pass.
    pub(crate) fn pump(
        &mut self,
        mut send: impl FnMut(u32, &[u8]) -> Sent,
        ended: &mut Vec<Ended<F>>,
    ) {
        self.fresh = false;
        let mut blocked: Vec<u64> = self.flight.iter().map(|f| f.sid).collect();
        let mut kept = VecDeque::with_capacity(self.waiting.len());
        while let Some(call) = self.waiting.pop_front() {
            if blocked.contains(&call.sid) {
                kept.push_back(call);
                continue;
            }
            match send(call.slot, &call.req) {
                Sent::Out => {
                    blocked.push(call.sid);
                    self.flight.push(Flight { sid: call.sid, finish: call.finish });
                }
                Sent::Full => {
                    blocked.push(call.sid);
                    kept.push_back(call);
                }
                Sent::Gone => match call.finish {
                    Fin::Call(finish) => ended.push(Ended { finish, reply: None }),
                    Fin::Chain(ticket, chain) => self.onward(ticket, chain, None),
                },
            }
        }
        self.waiting = kept;
        // Every leg a gone service made way for was tried above: none is new to the loop.
        self.fresh = false;
    }

    /// A reply from the service whose kernel id is `sid`: the call it ends, or `None` when no
    /// call is in flight to that service (the reply is refused and dropped).
    pub(crate) fn answer(&mut self, sid: u64, reply: &[u8]) -> Option<Ended<F>> {
        if sid == 0 {
            return None;
        }
        let at =
            self.flight.iter().position(|f| f.sid == sid && matches!(f.finish, Fin::Call(_)))?;
        match self.flight.swap_remove(at).finish {
            Fin::Call(finish) => Some(Ended { finish, reply: Some(reply.to_vec()) }),
            Fin::Chain(..) => None,
        }
    }

    /// Whether a call was asked since the last pump — the loop must not sleep before sending it.
    /// A call kept by a full queue is not fresh: the next wake sends it.
    pub(crate) fn owed(&self) -> bool {
        self.fresh
    }
}
