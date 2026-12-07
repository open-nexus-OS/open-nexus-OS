// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the harness as a client of the compute broker (RFC-0122 §4): a session is an
//! event endpoint the broker answers on. The endpoint is minted for the session and the
//! broker holds its only foreign SEND, so every wait here ends in one of two ways — an
//! event, or the broker's death (last-sender EOF, RFC-0079). No wait consults a clock: a job
//! that never answers is ended by the broker's own deadline, and that is an event too.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: every `SELFTEST: pinched …` marker runs through here

use core::cell::Cell;

use nexus_ipc::budget::{self, NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::{exchange, SlotPair};
use pinched::protocol as pn;

/// The number of the harness's session among the sessions of its kernel id: the harness is
/// one process and holds one session at a time, so a session opened again replaces the last.
const NUMBER: u32 = 1;

/// A session with the broker.
pub(crate) struct Session {
    send: u32,
    events: SlotPair,
    next_job: Cell<u32>,
}

/// The route to the broker (the ask parks while the service is down).
pub(crate) fn route() -> Option<u32> {
    match budget::route_with_nonce(b"pinched", NonceMismatchBudget::new(64)) {
        RouteRetryOutcome::Success { send_slot, .. } => Some(send_slot),
        _ => None,
    }
}

impl Session {
    pub(crate) fn open() -> Option<Self> {
        Self::open_on(route()?)
    }

    /// Opens a session over `send`: `None` when the instance behind it died before it
    /// answered (or refused).
    pub(crate) fn open_on(send: u32) -> Option<Self> {
        let events = exchange::mint_reply_channel(NonceMismatchBudget::new(64))?;
        let session = Self { send, events, next_job: Cell::new(1) };
        let opened = nexus_abi::cap_clone(events.send).ok().is_some_and(|clone| {
            let open = pn::encode_plain(NUMBER, pn::OP_OPEN);
            let sent = exchange::send_with_cap(send, &open, clone).is_ok();
            if !sent {
                let _ = nexus_abi::cap_close(clone);
            }
            sent
        });
        if opened
            && session.event().is_some_and(|e| e.op == pn::OP_OPEN && e.status == pn::STATUS_OK)
        {
            Some(session)
        } else {
            session.drop_endpoint();
            None
        }
    }

    /// The next event; `None`: the broker died (or sent something that is no event).
    pub(crate) fn event(&self) -> Option<pn::Event> {
        let mut frame = [0u8; 64];
        let len = exchange::recv_reply(self.events.recv, &mut frame).ok()?;
        pn::Event::decode(&frame[..len])
    }

    /// A request that moves nothing.
    fn tell(&self, frame: &[u8]) -> bool {
        exchange::send_request(self.send, frame).is_ok()
    }

    /// A request of the session naming one number (`CANCEL job`, `SOURCE_DROP source`).
    pub(crate) fn numbered(&self, op: u8, number: u32) -> bool {
        self.tell(&pn::encode_numbered(NUMBER, op, number))
    }

    /// Submits a job over `object` (its header set pending first; the harness keeps its own
    /// capability to read the result). The job's number.
    pub(crate) fn submit(&self, class: u8, kind: u8, params: &[u8], object: u32) -> Option<u32> {
        let job = self.next_job.get();
        self.next_job.set(job.wrapping_add(1));
        nexus_abi::vmo_write(object, 0, &[0u8; pn::HDR_LEN]).ok()?;
        let clone = nexus_abi::cap_clone(object).ok()?;
        let (frame, len) = pn::Submit::new(job, class, kind, params).encode(NUMBER);
        if exchange::send_with_cap(self.send, &frame[..len], clone).is_err() {
            let _ = nexus_abi::cap_close(clone);
            return None;
        }
        Some(job)
    }

    /// Hands the broker `bytes` as source `number`, in a memory object made for them. A
    /// source the broker takes is not answered; one it refuses is (an event of `OP_SOURCE`).
    pub(crate) fn source(&self, number: u32, bytes: &[u8]) -> bool {
        let Ok(object) = nexus_abi::vmo_create(bytes.len().max(1)) else { return false };
        let frame = pn::encode_source(NUMBER, number, bytes.len() as u32);
        let sent = nexus_abi::vmo_write(object, 0, bytes).is_ok()
            && exchange::send_with_cap(self.send, &frame, object).is_ok();
        if !sent {
            let _ = nexus_abi::cap_close(object);
        }
        sent
    }

    /// The next event, which must be the answer to `job`.
    pub(crate) fn answer(&self, job: u32) -> Option<pn::Event> {
        self.event().filter(|e| e.op == pn::OP_SUBMIT && e.job == job)
    }

    /// Submits a job and waits for its answer.
    pub(crate) fn run(&self, class: u8, kind: u8, params: &[u8], object: u32) -> Option<pn::Event> {
        let job = self.submit(class, kind, params, object)?;
        self.answer(job)
    }

    /// The broker's counters. Its event comes after the events of every request before it
    /// on this session that was answered at once, so it is also a barrier: the broker has
    /// read everything sent before.
    pub(crate) fn stats(&self) -> Option<pn::Event> {
        if !self.tell(&pn::encode_plain(NUMBER, pn::OP_STATS)) {
            return None;
        }
        self.event().filter(|e| e.op == pn::OP_STATS)
    }

    /// Ends the session and gives its endpoint back.
    pub(crate) fn end(self) {
        let _ = self.tell(&pn::encode_plain(NUMBER, pn::OP_CLOSE));
        self.drop_endpoint();
    }

    fn drop_endpoint(&self) {
        let _ = nexus_abi::cap_close(self.events.send);
        let _ = nexus_abi::cap_close(self.events.recv);
    }
}

/// A job object of `len` bytes, closed when dropped.
pub(crate) struct Object(pub(crate) u32);

impl Object {
    pub(crate) fn new(len: usize) -> Option<Self> {
        nexus_abi::vmo_create(len.max(pn::HDR_LEN)).ok().map(Self)
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        let _ = nexus_abi::cap_close(self.0);
    }
}
