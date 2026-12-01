// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The router's RFC-0079 last-sender-EOF accessors — the `had_sender` latch and the
//! recv-waiter drain the EOF judgement wakes. Split out of `ipc/mod.rs` (structure-gate); the
//! decision itself is the host-tested predicate in `crate::ipc_eof`, who still holds the
//! endpoint is its header's count (`ipc/lifetime.rs`, RFC-0102), the judgement lives in
//! `syscall::api::eof_scan`.
//! OWNERS: @kernel-ipc-team
//! STATUS: Functional
//! API_STABILITY: Unstable

use alloc::vec::Vec;

use super::{EndpointId, Router, WaiterId};

/// What a caller that waits for its reply finds at the reply endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outlook {
    /// A message is queued.
    Message,
    /// No message, and the last peer that could send one is gone.
    PeerClosed,
    /// No message yet: a peer may still send one.
    Open,
}

impl Router {
    /// Registers `pid` as a receiver of `id` and reads what it finds there, in one hold of the
    /// endpoint. A message queued or a peer gone before the hold is in the answer; one after it
    /// finds the registration. The call's wait used eight holds of the same lock for this.
    pub fn register_reply_waiter(
        &self,
        id: EndpointId,
        pid: WaiterId,
    ) -> Result<Outlook, super::IpcError> {
        let mut ep = self.ep(id).ok_or(super::IpcError::NoSuchEndpoint)?;
        if !ep.alive {
            return Err(super::IpcError::NoSuchEndpoint);
        }
        ep.register_recv_waiter(pid);
        if !ep.queue.is_empty() {
            return Ok(Outlook::Message);
        }
        let any_sender = ep.counts.foreign_senders() > 0;
        ep.had_sender |= any_sender;
        Ok(if crate::ipc_eof::should_disconnect(true, ep.had_sender, any_sender) {
            Outlook::PeerClosed
        } else {
            Outlook::Open
        })
    }

    /// A receiver about to wait on `id`, in one hold: the EOF latch is cleared (it observed the
    /// endpoint), a queued message is taken, and only without one `pid` is registered. A sender
    /// writes before the hold (its message is the answer) or after it (it finds `pid`).
    pub fn recv_or_register(
        &self,
        id: EndpointId,
        pid: WaiterId,
    ) -> Result<Option<super::Message>, super::IpcError> {
        let mut ep = self.ep(id).ok_or(super::IpcError::NoSuchEndpoint)?;
        ep.eof_pending = false;
        match ep.pop() {
            Ok(msg) => {
                self.release(&ep, msg.payload.len());
                Ok(Some(msg))
            }
            Err(super::IpcError::QueueEmpty) => {
                ep.register_recv_waiter(pid);
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    /// RFC-0079: whether endpoint `id` has EVER had a sender (the monotonic
    /// latch). `false` for a missing/dead endpoint. The EOF decision requires
    /// this true, so an endpoint that never had a sender never wrongly EOFs.
    #[must_use]
    pub fn endpoint_had_sender(&self, id: EndpointId) -> bool {
        self.ep(id).is_some_and(|ep| ep.had_sender)
    }

    /// ADR-0082: marks (or unmarks) `id` as an endpoint whose receiver is frozen — a send that
    /// finds its queue full is refused with `Frozen` instead of parking.
    pub fn set_endpoint_frozen(&self, id: EndpointId, frozen: bool) {
        if let Some(mut ep) = self.ep(id) {
            ep.frozen = frozen;
        }
    }

    /// ADR-0082: whether a receiver of `id` is frozen (an `ipc_call` to it is refused).
    #[must_use]
    pub fn endpoint_frozen(&self, id: EndpointId) -> bool {
        self.ep(id).is_some_and(|ep| ep.frozen)
    }

    /// RFC-0079: latches endpoint `id` as having had a sender (called when the
    /// recv-block scan observes a live SEND cap, complementing the send path).
    pub fn mark_endpoint_had_sender(&self, id: EndpointId) {
        if let Some(mut ep) = self.ep(id) {
            ep.had_sender = true;
        }
    }

    /// TASK-0324 P7-d: latches "the last peer is gone" on `id` (set by the scan that decided
    /// EOF) so `waitset_wait` reports the member ready; see `Endpoint::eof_pending`.
    pub fn set_eof_pending(&self, id: EndpointId) {
        if let Some(mut ep) = self.ep(id) {
            ep.eof_pending = true;
        }
    }

    /// Clears the EOF latch of `id` (a receiver observed the endpoint, or a sender wrote).
    pub fn clear_eof_pending(&self, id: EndpointId) {
        if let Some(mut ep) = self.ep(id) {
            ep.eof_pending = false;
        }
    }

    /// Whether `id` carries the EOF latch (a waitset readiness input).
    #[must_use]
    pub fn eof_pending(&self, id: EndpointId) -> bool {
        self.ep(id).is_some_and(|ep| ep.alive && ep.eof_pending)
    }

    /// Whether a send to `id` would find room — the readiness of a waitset's WRITABLE member
    /// (RFC-0033, TASK-0339). A missing or dead endpoint, or one no receiver can drain any more,
    /// reads as writable too: the sender's next send learns the death (`PeerClosed`) instead of
    /// waiting for room that never comes.
    #[must_use]
    pub fn writable(&self, id: EndpointId) -> bool {
        self.ep(id).is_none_or(|ep| !ep.alive || ep.receiver_gone || ep.queue.len() < ep.depth)
    }

    /// RFC-0079: drains endpoint `id`'s recv-waiters so they re-run recv (used
    /// when the last SEND cap closed — a blocked EOF-opted receiver re-scans
    /// and returns `PeerClosed`). Empty for a missing/dead endpoint.
    pub fn drain_recv_waiters(&self, id: EndpointId) -> Vec<WaiterId> {
        match self.ep(id) {
            Some(mut ep) if ep.alive => ep.recv_waiters.drain(..).collect(),
            _ => Vec::new(),
        }
    }

    /// TASK-0339: registers `pid` — a waitset with an armed sender's member — as waiting for
    /// room in `id`. Apart from the parked senders (`register_send_waiter`): a receive wakes
    /// every writable waiter beside the first parked sender, never instead of it.
    pub fn register_writable_waiter(
        &self,
        id: EndpointId,
        pid: WaiterId,
    ) -> Result<(), super::IpcError> {
        let mut ep = self.ep(id).ok_or(super::IpcError::NoSuchEndpoint)?;
        if !ep.alive {
            return Err(super::IpcError::NoSuchEndpoint);
        }
        if !ep.writable_waiters.contains(&pid) {
            ep.writable_waiters.push_back(pid);
        }
        Ok(())
    }

    /// Removes `pid` from `id`'s writable waiters (idempotent).
    pub fn remove_writable_waiter(&self, id: EndpointId, pid: WaiterId) {
        if let Some(mut ep) = self.ep(id) {
            ep.writable_waiters.retain(|p| *p != pid);
        }
    }

    /// One waitset waiting for room in `id` — a receive takes them all, one at a time (no
    /// allocation on the receive path).
    pub fn pop_writable_waiter(&self, id: EndpointId) -> Option<WaiterId> {
        self.ep(id).filter(|ep| ep.alive)?.writable_waiters.pop_front()
    }
}
