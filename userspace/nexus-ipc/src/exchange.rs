// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The ONE request/reply exchange (TASK-0324 P7-b, RFC-0093 §1) — and it has NO
//! timeout. A request carries a moved SEND clone of the caller's reply channel; the caller
//! then blocks on that channel's RECV with last-sender EOF opted in (RFC-0079). Exactly two
//! things can end the wait: the reply frame, or the peer's DEATH — the kernel reaps a dead
//! task's caps through the same last-peer scan a `cap_close` runs, and the channel's owner
//! (this caller, which keeps the SEND base it clones from) is never counted as its own peer.
//! A live peer that never answers is a supervision truth (ADR-0057), not a client timer:
//! nothing here consults a clock. Before P7-b every caller carried a "liveness bound"
//! because a dead peer could not wake it; that bound is gone with the cause.
//!
//! The reply channel is the caller's declared, init-minted inbox (`slots::<svc>::REPLY`,
//! `nexus-service-topology`) or a channel minted on demand from init's factory
//! (`@mint-pair`, [`mint_reply_channel`]).
//!
//! The forms, and when each one is right (TASK-0054C P2-c/P2-d — this is the whole client
//! surface; a service that hand-builds a `MsgHeader` with `CAP_MOVE` is working around a gap
//! that should be closed HERE instead):
//!
//! | form | moves a cap | waits | use it when |
//! |---|---|---|---|
//! | [`call_into`] | reply | for the answer | the inbox is PRIVATE and sequential — the frame that arrives IS the answer |
//! | [`call_matching`] | reply | for the answer | the inbox is structurally SHARED — several services answer into it, so the answer is the frame your predicate recognises |
//! | [`send_call`] + [`recv_reply`] | reply | later | there is useful work between asking and collecting |
//! | [`send_call`] + [`recv_reply_with_cap`] | reply out, DATA back | later | the answer GRANTS a capability (a device ring's doorbell, the SDIO transport's object) |
//! | [`send_with_cap`] | DATA (a VMO, a push channel) | for queue space | the receiver keeps the cap; there is no answer |
//! | [`send_with_cap_nonblocking`] | DATA | never | same, but the caller RETRIES instead of blocking |
//! | [`send_nonblocking`] | nothing | never | fire-and-forget: no cap, so no ack can rot on anyone's inbox |
//! | [`send_request`] + [`recv_response`] | nothing | for queue space / the answer | a `SharedResponse` route: the server answers on its OWN endpoint |
//! | [`send_request`] + [`recv_response_with_cap`] | nothing out, DATA back | for queue space / the answer | a `SharedResponse` route whose answer GRANTS an object (gpud's framebuffer: the mode rides the frame, the object the cap slot) |
//!
//! **A reply inbox belongs to one thread** (TASK-0366 P1, RFC-0124). The declared inbox is the
//! process's FIRST thread's — the one that runs its loop. Any other thread that starts an
//! exchange uses a reply channel of its own, kept in its control block
//! (`nexus_abi::thread::Tcb`), minted from init's factory at its first call and closed at its
//! end: [`call_into`], [`call_matching`] and [`send_call`] put it in place of the pair they
//! are given ([`reply_of`]). Two threads waiting on one inbox would receive each other's
//! answers. A thread whose process may not mint (`@mint-pair` is allow-listed per identity) is
//! REFUSED the exchange — it never falls back to the shared inbox.
//!
//! Nothing here PARKS a frame for a later exchange: a thread has one exchange in flight on its
//! inbox, and a frame that is not this exchange's
//! answer belongs to another leg of a shared inbox. `nexus_ipc::reqrep` — the nonce generator,
//! the reply buffer and the frame stash that used to park them — is deleted (RFC-0019's
//! contract survives as `call_matching`'s predicate; RFC-0096 records why).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU — `SELFTEST: exec child eof on exit ok` proves the death wake; every
//!   exchange in the ladder runs through here. The inbox rule: `reply_rule.rs` (host,
//!   `test_reject_two_threads_share_a_reply_inbox`) and `SELFTEST: thread reply inbox ok`.

#![cfg(all(nexus_env = "os", feature = "os-lite"))]

use nexus_service_topology::SlotPair;

use crate::{IpcError, Result};

/// The reply channel an exchange of the CALLING thread answers on: `declared` for the process's
/// first thread, the thread's own for every other — minted at its first exchange, closed at
/// its end. `Err(Unsupported)`: this thread has none and init gives its process none.
///
/// The split form names it itself: `let reply = reply_of(REPLY)?; send_call(.., reply, ..)?;
/// recv_reply(reply.recv, ..)`.
pub fn reply_of(declared: SlotPair) -> Result<SlotPair> {
    let me = nexus_abi::thread::current();
    let mint = || {
        mint_reply_channel(crate::route::NonceMismatchBudget::new(64))
            .map(|own| (own.send, own.recv))
    };
    let ((send, recv), minted) = crate::reply_rule::inbox_of(
        me.is_first(),
        (declared.send, declared.recv),
        me.reply(),
        mint,
    )
    .map_err(|_| IpcError::Unsupported)?;
    if minted {
        me.set_reply(send, recv);
    }
    Ok(SlotPair::new(send, recv))
}

/// Sends `frame` to `send_slot` with a fresh SEND clone of `reply` moved along, then waits for
/// the reply on `reply.recv` into the caller's buffer (alloc-free; the length is the reply's).
/// Blocks without a deadline: the reply or the peer's death ends it. A reply longer than `out`
/// is truncated (`IPC_SYS_TRUNCATE`) — size `out` for the protocol (`IPC_PAYLOAD_MAX` is the
/// transport cap; a protocol's own bound is smaller and known to its caller).
pub fn call_into(send_slot: u32, reply: SlotPair, frame: &[u8], out: &mut [u8]) -> Result<usize> {
    // ONE trap since TASK-0054C P5a: `ipc_call` sends the request and waits on the endpoint of
    // the capability it moves, and a reply within `IPC_SHORT_MAX` comes home in registers — the
    // caller never re-enters the kernel to collect it. The two-trap shape below it
    // (`send_call` + `recv_reply`) stays for the exchange whose answer is collected LATER.
    let reply = reply_of(reply)?;
    let clone = nexus_abi::cap_clone(reply.send).map_err(|_| IpcError::Unsupported)?;
    let hdr =
        nexus_abi::MsgHeader::new(clone, 0, 0, nexus_abi::ipc_hdr::CAP_MOVE, frame.len() as u32);
    match nexus_abi::ipc_call(send_slot, &hdr, frame, out) {
        Ok(n) => Ok(n),
        Err(e) => {
            // A refused send rolls the moved capability back into our slot; a failure after the
            // commit (a dead peer) already consumed it and this close is a harmless no-op.
            let _ = nexus_abi::cap_close(clone);
            Err(map(e))
        }
    }
}

/// The first half of [`call_into`]: sends `frame` with a fresh SEND clone of `reply` moved
/// along and RETURNS, leaving the answer on `reply.recv` for the caller to collect later with
/// [`recv_reply`] or [`call_matching`]'s predicate loop. For an exchange with useful work in
/// between — execd loads the ELF while bundlemgrd streams the payload into the armed VMO,
/// settingsd keeps serving while statefsd commits a put.
///
/// The caller MUST read the answer: this still starts an exchange, so the ack is awaited, just
/// not on the next line. A send whose answer nobody collects is the defect TASK-0054C P2-c
/// removed — use [`send_nonblocking`] (no cap moves, no answer exists) or [`send_with_cap`]
/// (the cap is data) when nothing is to be awaited.
pub fn send_call(send_slot: u32, reply: SlotPair, frame: &[u8]) -> Result<()> {
    // The caller collects the answer on the pair it named: from a thread that is not the
    // first, that must be the thread's own (`reply_of`) — the shared inbox is refused.
    if reply_of(reply)? != reply {
        return Err(IpcError::Unsupported);
    }
    let clone = nexus_abi::cap_clone(reply.send).map_err(|_| IpcError::Unsupported)?;
    let hdr =
        nexus_abi::MsgHeader::new(clone, 0, 0, nexus_abi::ipc_hdr::CAP_MOVE, frame.len() as u32);
    // A full server queue is backpressure to WAIT out; a dead server wakes this send.
    if let Err(e) = nexus_abi::ipc_send_v1(send_slot, &hdr, frame, 0, 0) {
        let _ = nexus_abi::cap_close(clone);
        return Err(map(e));
    }
    Ok(())
}

/// Waits on `recv_slot` for one frame with EOF opted in: the frame, or `Disconnected` once the
/// peer that held the moved SEND cap is gone (it replied-and-closed without a frame queued,
/// or it died).
pub fn recv_reply(recv_slot: u32, out: &mut [u8]) -> Result<usize> {
    let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
    nexus_abi::ipc_recv_v1(
        recv_slot,
        &mut hdr,
        out,
        nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF,
        0,
    )
    .map(|n| n as usize)
    .map_err(map)
}

/// [`recv_reply`] for an answer that moves a capability back: the frame's length and the slot the
/// kernel installed it at, `None` when the answer moved none. What the caller does not expect it
/// closes.
pub fn recv_reply_with_cap(recv_slot: u32, out: &mut [u8]) -> Result<(usize, Option<u32>)> {
    let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
    let flags = nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF;
    let n = nexus_abi::ipc_recv_v1(recv_slot, &mut hdr, out, flags, 0).map_err(map)?;
    let moved = ((hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE) != 0).then_some(hdr.src);
    Ok((n, moved))
}

/// Mints a private reply channel from init's endpoint factory (`@mint-pair`, allow-listed
/// per identity in init's responder). For a caller whose exchanges may overlap (a second
/// request before the first answered) — one channel per in-flight exchange.
pub fn mint_reply_channel(mismatch_budget: crate::route::NonceMismatchBudget) -> Option<SlotPair> {
    match crate::route::route_with_nonce(b"@mint-pair", mismatch_budget) {
        crate::route::RouteRetryOutcome::Success { send_slot, recv_slot } => {
            Some(SlotPair::new(send_slot, recv_slot))
        }
        _ => None,
    }
}

/// [`call_into`] for a reply channel the caller ALSO uses for fire-and-forget traffic (audit
/// appends whose acks are never read): waits until `accept` recognises the answer, dropping
/// every other queued frame. Still no clock — the answer or the peer's death ends it.
pub fn call_matching<T>(
    send_slot: u32,
    reply: SlotPair,
    frame: &[u8],
    out: &mut [u8],
    mut accept: impl FnMut(&[u8]) -> Option<T>,
) -> Result<T> {
    let reply = reply_of(reply)?;
    let mut n = call_into(send_slot, reply, frame, out)?;
    loop {
        let len = core::cmp::min(n, out.len());
        if let Some(v) = accept(&out[..len]) {
            return Ok(v);
        }
        n = recv_reply(reply.recv, out)?;
    }
}

/// Sends `frame` with `moved_cap` handed to the receiver, where the cap is DATA — a VMO the
/// server fills, a push channel it will write to, a surface's event channel — and NEVER a
/// reply inbox: nothing is awaited here, so this send can never leave an unread ack on
/// someone's reply queue. Blocks for queue space without a clock. On success the cap belongs
/// to the receiver; on failure it is still the caller's and the caller decides its fate.
pub fn send_with_cap(send_slot: u32, frame: &[u8], moved_cap: u32) -> Result<()> {
    let hdr = nexus_abi::MsgHeader::new(
        moved_cap,
        0,
        0,
        nexus_abi::ipc_hdr::CAP_MOVE,
        frame.len() as u32,
    );
    nexus_abi::ipc_send_v1(send_slot, &hdr, frame, 0, 0).map(|_| ()).map_err(map)
}

/// [`send_with_cap`] for a registration the caller RETRIES rather than waits out: a full queue
/// drops the frame and returns, the cap stays the caller's, and the next attempt tries again.
/// For a subscriber that must not block on the service it subscribes to — windowd registers its
/// settings watches one per frame from the compositor loop, where waiting for settingsd's queue
/// would stall the frame the user is looking at.
pub fn send_with_cap_nonblocking(send_slot: u32, frame: &[u8], moved_cap: u32) -> Result<()> {
    let hdr = nexus_abi::MsgHeader::new(
        moved_cap,
        0,
        0,
        nexus_abi::ipc_hdr::CAP_MOVE,
        frame.len() as u32,
    );
    nexus_abi::ipc_send_v1(send_slot, &hdr, frame, nexus_abi::IPC_SYS_NONBLOCK, 0)
        .map(|_| ())
        .map_err(map)
}

/// Fire-and-forget send of a frame nobody answers: no cap moves with it, so it can never
/// leave an unread ack on a reply inbox, and it never waits — a full queue drops the frame
/// rather than stalling the sender. For traffic that is best-effort by contract (log lines,
/// audit records), where a blocking send would make an observability leg a liveness edge.
pub fn send_nonblocking(send_slot: u32, frame: &[u8]) -> Result<()> {
    let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, frame.len() as u32);
    nexus_abi::ipc_send_v1(send_slot, &hdr, frame, nexus_abi::IPC_SYS_NONBLOCK, 0)
        .map(|_| ())
        .map_err(map_plain)
}

/// Blocking send of a plain request (no reply cap moved — the target answers on its own
/// response endpoint, a `SharedResponse` route). No deadline: queue space or the peer's death.
pub fn send_request(send_slot: u32, frame: &[u8]) -> Result<()> {
    let hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, frame.len() as u32);
    nexus_abi::ipc_send_v1(send_slot, &hdr, frame, 0, 0).map(|_| ()).map_err(map_plain)
}

/// Blocking receive of one frame from a `SharedResponse` route's RECV half (no EOF: that
/// endpoint is the server's, not ours — its death closes it and wakes us with an error).
pub fn recv_response(recv_slot: u32, out: &mut [u8]) -> Result<usize> {
    let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
    nexus_abi::ipc_recv_v1(recv_slot, &mut hdr, out, nexus_abi::IPC_SYS_TRUNCATE, 0)
        .map(|n| n as usize)
        .map_err(map)
}

/// [`recv_response`] for an answer that moves a DATA cap back — a grant (RFC-0098 C7: gpud
/// answers windowd's framebuffer request with the mode in the frame and a clone of the
/// framebuffer object in the cap slot). Returns the frame length and the slot the kernel
/// installed the moved cap at, `None` when the answer moved none. Same wait as
/// [`recv_response`]: the answer or the server's death, no clock.
pub fn recv_response_with_cap(recv_slot: u32, out: &mut [u8]) -> Result<(usize, Option<u32>)> {
    let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
    let n = nexus_abi::ipc_recv_v1(recv_slot, &mut hdr, out, nexus_abi::IPC_SYS_TRUNCATE, 0)
        .map_err(map)? as usize;
    let moved = ((hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE) != 0).then_some(hdr.src);
    Ok((n, moved))
}

/// Frames a matched wait drops before it gives up — a response endpoint holds a handful.
pub const STRAYS_MAX: usize = 64;

/// [`recv_response_with_cap`] until `accept` takes a frame: one that is not the awaited answer —
/// a stray a dead predecessor left on a shared response endpoint (RFC-0112: a restarted
/// compositor's first waits on gpud) — is dropped with any capability it moved. Bounded by
/// [`STRAYS_MAX`] strays (`Err(Unsupported)`: the answer never came), never by a clock.
pub fn recv_response_matching(
    recv_slot: u32,
    out: &mut [u8],
    accept: impl Fn(&[u8]) -> bool,
) -> Result<(usize, Option<u32>)> {
    for _ in 0..STRAYS_MAX {
        let (n, moved) = recv_response_with_cap(recv_slot, out)?;
        if accept(&out[..n.min(out.len())]) {
            return Ok((n, moved));
        }
        if let Some(cap) = moved {
            let _ = nexus_abi::cap_close(cap);
        }
    }
    Err(IpcError::Unsupported)
}

/// [`map`] for a send that moves no capability: the one endpoint it names is the receiver's, so
/// one that died with its owner is a peer that is gone. (With a capability `NoSuchEndpoint` may
/// also mean the one that was to move.)
fn map_plain(err: nexus_abi::IpcError) -> IpcError {
    match err {
        nexus_abi::IpcError::NoSuchEndpoint => IpcError::Disconnected,
        e => map(e),
    }
}

fn map(err: nexus_abi::IpcError) -> IpcError {
    match err {
        nexus_abi::IpcError::PeerClosed => IpcError::Disconnected,
        nexus_abi::IpcError::NoSpace => IpcError::NoSpace,
        e => IpcError::Kernel(e),
    }
}

/// A blocking fire-and-forget send on the kernel's v1 syscall (slot + `MsgHeader`): queue space
/// or the peer's death ends the wait — no clock (TASK-0324 P7-d). For a frame that moves no
/// reply capability; an exchange that is answered goes through [`call_into`] / [`send_call`].
pub fn send_blocking(send_slot: u32, hdr: &nexus_abi::MsgHeader, bytes: &[u8]) -> Result<()> {
    nexus_abi::ipc_send_v1(send_slot, hdr, bytes, 0, 0).map(|_| ()).map_err(|err| match err {
        nexus_abi::IpcError::QueueFull | nexus_abi::IpcError::QueueEmpty => IpcError::WouldBlock,
        e => IpcError::Kernel(e),
    })
}
