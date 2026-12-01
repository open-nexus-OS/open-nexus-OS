// Copyright 2024 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one IPC endpoint's queue + waiter lists — the per-endpoint state
//! the `Router` (parent) manages. Split out of `ipc/mod.rs` (RFC-0079,
//! module-size ratchet). Fields/methods are `pub(super)` so only the Router
//! touches them. The `had_sender` latch drives RFC-0079 last-sender EOF.
//! OWNERS: @kernel-ipc-team
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: exercised via Router host tests in `ipc/mod.rs`

use super::table::{Counted, OwnerBook};
use super::{IpcError, Message, WaiterId};
use crate::cap::{Held, HeldCounts};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub(super) struct Endpoint {
    /// The capabilities held to this endpoint, counted where each one is made and dropped
    /// (RFC-0102): who can still send, who can still receive, whether anything holds it at
    /// all. Kept while the slot is dead — its id is handed out again only at zero.
    pub(super) counts: Arc<HeldCounts>,
    pub(super) queue: VecDeque<Message>,
    pub(super) depth: usize,
    pub(super) queued_bytes: usize,
    pub(super) max_queued_bytes: usize,
    pub(super) owner: Option<WaiterId>,
    pub(super) alive: bool,
    pub(super) recv_waiters: VecDeque<WaiterId>,
    pub(super) send_waiters: VecDeque<WaiterId>,
    /// TASK-0339 (RFC-0033 amendment): waitsets waiting for ROOM here (an armed sender's
    /// member). Apart from the parked senders: every receive wakes all of them beside the first
    /// parked sender, so a waitset never takes a parked sender's wake.
    pub(super) writable_waiters: VecDeque<WaiterId>,
    /// RFC-0079: monotonic latch — set once a sender has been OBSERVED (a
    /// successful send, or a recv-block scan that found a live SEND cap).
    /// Never cleared. Last-sender EOF requires this true, so an endpoint that
    /// never had a sender can never wrongly EOF (a server blocking at boot).
    pub(super) had_sender: bool,
    /// TASK-0324 P7-d: the last peer left while `had_sender` held (the exit / cap-close scan
    /// decided EOF). A waitset counts it as READY so a waiter on many endpoints learns of a
    /// peer's death like a single blocked receiver does; cleared by the next send to, or
    /// recv from, this endpoint (the receiver observed it; the dynamic scan stays the truth).
    pub(super) eof_pending: bool,
    /// TASK-0333 6a: no RECV capability to this endpoint exists anywhere (the scan at a
    /// `cap_close` or an exit decided it). A send after this returns `PeerClosed` — nobody
    /// can ever drain the queue, so a sender must not park on it. Cleared only by a revive
    /// (the slot's next tenant starts fresh).
    pub(super) receiver_gone: bool,
    /// ADR-0082: a receiver of this endpoint is frozen. A send that finds the queue full
    /// returns `Frozen` instead of parking; what fits the queue waits for the thaw.
    pub(super) frozen: bool,
    /// The owner's book: what a send reserves its bytes from.
    pub(super) book: Option<Arc<OwnerBook>>,
    /// This endpoint's place in the book's live count, while it lives.
    counted: Option<Counted>,
}

impl Endpoint {
    /// The endpoint `counts` is the header of (its id, its owner).
    pub(super) fn with_depth(
        depth: usize,
        owner: Option<WaiterId>,
        counts: Arc<HeldCounts>,
        counted: Option<Counted>,
    ) -> Self {
        // Byte-based DoS hardening: in addition to queue depth, cap the total bytes that can be
        // buffered in an endpoint. This keeps memory use bounded even if messages are large.
        //
        // NOTE: payloads are already bounded at syscall entry by IPC_PAYLOAD_MAX; this compounds
        // that bound over the queue depth. Exceeding THIS stays `NoSpace` (the receiver's budget
        // is full, retry may help), never `TooBig` (the message can never fit) — TASK-0054C P3b.
        let max_queued_bytes = depth.saturating_mul(super::IPC_PAYLOAD_MAX);
        Self {
            counts,
            queue: VecDeque::new(),
            depth,
            queued_bytes: 0,
            max_queued_bytes,
            owner,
            alive: true,
            recv_waiters: VecDeque::new(),
            send_waiters: VecDeque::new(),
            writable_waiters: VecDeque::new(),
            had_sender: false,
            eof_pending: false,
            receiver_gone: false,
            frozen: false,
            book: counted.as_ref().map(|counted| counted.book().clone()),
            counted,
        }
    }

    /// The endpoint is dead from here on, and out of its owner's count.
    pub(super) fn die(&mut self) {
        self.alive = false;
        self.counted = None;
    }

    pub(super) fn push(&mut self, msg: Message) -> core::result::Result<(), (IpcError, Message)> {
        if !self.alive {
            return Err((IpcError::NoSuchEndpoint, msg));
        }
        if self.receiver_gone {
            return Err((IpcError::PeerClosed, msg));
        }
        if self.frozen && self.queue.len() >= self.depth {
            return Err((IpcError::Frozen, msg));
        }
        if self.queue.len() >= self.depth {
            return Err((IpcError::QueueFull, msg));
        }
        let len = msg.payload.len();
        if self.queued_bytes.saturating_add(len) > self.max_queued_bytes {
            return Err((IpcError::NoSpace, msg));
        }
        self.queue.push_back(msg);
        self.queued_bytes = self.queued_bytes.saturating_add(len);
        Ok(())
    }

    /// Head payload length without dequeuing (TASK-0054C P4a).
    pub(super) fn peek_payload_len(&self) -> Option<usize> {
        self.queue.front().map(|m| m.payload.len())
    }

    pub(super) fn pop(&mut self) -> Result<Message, IpcError> {
        if !self.alive {
            return Err(IpcError::NoSuchEndpoint);
        }
        let msg = self.queue.pop_front().ok_or(IpcError::QueueEmpty)?;
        self.queued_bytes = self.queued_bytes.saturating_sub(msg.payload.len());
        Ok(msg)
    }

    pub(super) fn push_front(&mut self, msg: Message) -> Result<(), IpcError> {
        if !self.alive {
            return Err(IpcError::NoSuchEndpoint);
        }
        if self.queue.len() >= self.depth {
            return Err(IpcError::QueueFull);
        }
        let len = msg.payload.len();
        if self.queued_bytes.saturating_add(len) > self.max_queued_bytes {
            return Err(IpcError::NoSpace);
        }
        self.queue.push_front(msg);
        self.queued_bytes = self.queued_bytes.saturating_add(len);
        Ok(())
    }

    pub(super) fn register_recv_waiter(&mut self, pid: WaiterId) {
        if !self.alive {
            return;
        }
        if self.recv_waiters.iter().any(|p| *p == pid) {
            return;
        }
        self.recv_waiters.push_back(pid);
    }

    pub(super) fn register_send_waiter(&mut self, pid: WaiterId) {
        if !self.alive {
            return;
        }
        if self.send_waiters.iter().any(|p| *p == pid) {
            return;
        }
        self.send_waiters.push_back(pid);
    }

    pub(super) fn pop_recv_waiter(&mut self) -> Option<WaiterId> {
        self.recv_waiters.pop_front()
    }

    pub(super) fn pop_send_waiter(&mut self) -> Option<WaiterId> {
        self.send_waiters.pop_front()
    }

    pub(super) fn remove_recv_waiter(&mut self, pid: WaiterId) -> bool {
        let before = self.recv_waiters.len();
        self.recv_waiters.retain(|p| *p != pid);
        before != self.recv_waiters.len()
    }

    pub(super) fn remove_send_waiter(&mut self, pid: WaiterId) -> bool {
        let before = self.send_waiters.len();
        self.send_waiters.retain(|p| *p != pid);
        before != self.send_waiters.len()
    }

    pub(super) fn close_if_owned_by(
        &mut self,
        owner: WaiterId,
        dropped: &mut Vec<Held>,
    ) -> Option<(Vec<WaiterId>, Vec<WaiterId>)> {
        if !self.alive || self.owner != Some(owner) {
            return None;
        }
        self.die();
        self.clear_queue_into(dropped);
        let recv: Vec<WaiterId> = self.recv_waiters.drain(..).collect();
        // A waitset waiting for room learns the death like a parked sender does.
        let send: Vec<WaiterId> =
            self.send_waiters.drain(..).chain(self.writable_waiters.drain(..)).collect();
        Some((recv, send))
    }

    /// Empties a closing endpoint's queue. The capabilities still in flight in it go to
    /// `dropped` — the caller releases each like a `cap_close` (RFC-0112, amendment
    /// 2026-11-02): a reply capability moved with a request the dead server never read was the
    /// caller's last word on its inbox, and dropped unjudged its EOF never came.
    pub(super) fn clear_queue_into(&mut self, dropped: &mut Vec<Held>) {
        dropped.extend(self.queue.drain(..).filter_map(|msg| msg.moved_cap));
        self.queued_bytes = 0;
    }
}

impl super::Router {
    /// Head payload length without dequeuing: the call fastpath must know
    /// whether the answer fits the return registers before taking it
    /// (TASK-0054C P4a). Lives here, with the queue it reads, because
    /// `ipc/mod.rs` is at its structure-gate ceiling.
    pub fn peek_payload_len(&self, id: super::EndpointId) -> Option<usize> {
        self.ep(id).and_then(|ep| ep.peek_payload_len())
    }
}
