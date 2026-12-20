// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The fixed-slot transport every `svc.*` call rides over the child's provisioned `@reply`
//! inbox (child slots 10/9): a fresh SEND clone of the inbox moved with each request, the
//! service answering on it.
//!
//! - [`send_call`] sends a request WITHOUT waiting (TASK-0367 P5): the reply arrives later on
//!   the inbox, a member of the loop's waitset, and [`recv_reply`] takes it with the sender's
//!   kernel id — the id is what names the call (`svc_calls.rs`), never a payload field.
//! - [`exchange`] is the one exchange that waits (`nexus_ipc::exchange::call_into`): left
//!   before the event loop is armed (the boot's initial effects, the app record's load), for
//!   the app record's write (`probe/persist.rs`), the wall clock (`time_client.rs`) and the
//!   clipboard's key chord, each timed by the `apphost: ui wait` line. It takes the FIRST
//!   message on the shared inbox, so it starts only while no effect call is in flight
//!   ([`note_table`], `Calls::idle`); otherwise it sends nothing and says [`Deferred`] — counted
//!   as `deferred=` on the same line, its caller owes or falls back, never a wrong answer.
//! - [`call_at_close`]: the app record's write when the process ends right after — it does not
//!   wait for the calls in flight, it reads the inbox sender by sender until the state
//!   service's own answer.
//!
//! No deadline anywhere (RFC-0093 §7): a reply or the service's death ends an exchange.

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use crate::svc_calls::{Calls, CloseReply, Sent};
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};
use nexus_sdk_routes::{CHILD_REPLY_RECV_SLOT, CHILD_REPLY_SEND_SLOT};
use nexus_service_topology::SlotPair;

/// The inbox a reply arrives on (the loop's waitset member).
pub(crate) const REPLY_RECV: u32 = CHILD_REPLY_RECV_SLOT;

/// An effect call is in flight on the inbox — the mirror of `!Calls::idle()`, set by the
/// probe after every change of the flight list (`probe/calls.rs`: the only place that pumps
/// and answers). One table per process, one UI thread.
static CALLS_OUT: AtomicBool = AtomicBool::new(false);

/// The flight list changed: whether it is empty now.
pub(crate) fn note_table(idle: bool) {
    CALLS_OUT.store(!idle, Ordering::Relaxed);
}

/// Whether an effect call is in flight — a waiting exchange would be deferred now. The
/// clipboard's key chord asks first and owes itself instead (`probe/interaction/text_edit.rs`).
pub(crate) fn calls_out() -> bool {
    CALLS_OUT.load(Ordering::Relaxed)
}

/// A waiting exchange found effect calls in flight on the inbox and did not start.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Deferred;

/// Request/reply that waits for the answer, while no effect call is in flight: the reply
/// length (`Ok(None)` on any send/recv failure — the caller renders the `Err` arm), or
/// `Err(Deferred)` without sending when calls are out.
pub(crate) fn exchange(
    service_send_slot: u32,
    req: &[u8],
    resp: &mut [u8],
) -> Result<Option<usize>, Deferred> {
    if CALLS_OUT.load(Ordering::Relaxed) {
        crate::ui_wait::note_deferred();
        return Err(Deferred);
    }
    let reply = SlotPair::new(CHILD_REPLY_SEND_SLOT, CHILD_REPLY_RECV_SLOT);
    let n = crate::ui_wait::timed(crate::ui_wait::Site::Blocking, || {
        nexus_ipc::exchange::call_into(service_send_slot, reply, req, resp).ok()
    });
    Ok(n.map(|n| n.min(resp.len())))
}

/// [`exchange`] for a caller with no use for the difference: a deferred exchange is `None`
/// like a failed one. The clipboard's key chord never meets it: it owes itself while calls
/// are out ([`calls_out`]).
pub(crate) fn call_blocking(service_send_slot: u32, req: &[u8], resp: &mut [u8]) -> Option<usize> {
    exchange(service_send_slot, req, resp).ok().flatten()
}

/// The app record's write at a window's close — the process ends right after, so nothing may
/// be owed. With the table idle it is an [`exchange`]. With calls out it sends and then reads
/// the inbox, waiting: a call's reply ends its flight (dropped — nothing resumes any more), a
/// stray is dropped, and the answer of `want_sid` (the service in `slot`) with no call in
/// flight to it is the close's own (`Calls::close_reply`). It waits for that one service only —
/// the peer an exchange waits on anyway.
pub(crate) fn call_at_close<F>(
    calls: &RefCell<Calls<F>>,
    want_sid: u64,
    slot: u32,
    req: &[u8],
    resp: &mut [u8],
) -> Option<usize> {
    if calls.borrow().idle() {
        return exchange(slot, req, resp).ok().flatten();
    }
    crate::ui_wait::timed(crate::ui_wait::Site::Blocking, || {
        let clone = nexus_abi::cap_clone(CHILD_REPLY_SEND_SLOT).ok()?;
        let hdr =
            nexus_abi::MsgHeader::new(clone, 0, 0, nexus_abi::ipc_hdr::CAP_MOVE, req.len() as u32);
        // A full queue is waited out; a dead service wakes the send.
        if nexus_abi::ipc_send_v1(slot, &hdr, req, 0, 0).is_err() {
            let _ = nexus_abi::cap_close(clone);
            return None;
        }
        loop {
            let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
            let mut sid: u64 = 0;
            let flags = nexus_abi::IPC_SYS_TRUNCATE | nexus_abi::IPC_SYS_EOF;
            let n =
                nexus_abi::ipc_recv_v2(CHILD_REPLY_RECV_SLOT, &mut hdr, resp, &mut sid, flags, 0)
                    .ok()?;
            if hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE != 0 {
                let _ = nexus_abi::cap_close(hdr.src);
            }
            if calls.borrow_mut().close_reply(sid, want_sid) == CloseReply::Ours {
                return Some(n.min(resp.len()));
            }
        }
    })
}

/// Sends `req` to the service in `slot` with a SEND clone of the inbox moved along, without
/// waiting: on its way, the queue full (the call waits for the next pass), or nobody receives.
pub(crate) fn send_call(slot: u32, req: &[u8]) -> Sent {
    let Ok(clone) = nexus_abi::cap_clone(CHILD_REPLY_SEND_SLOT) else { return Sent::Full };
    let hdr =
        nexus_abi::MsgHeader::new(clone, 0, 0, nexus_abi::ipc_hdr::CAP_MOVE, req.len() as u32);
    match nexus_abi::ipc_send_v1(slot, &hdr, req, nexus_abi::IPC_SYS_NONBLOCK, 0) {
        Ok(_) => Sent::Out,
        Err(e) => {
            // A refused send rolls the moved capability back into our slot.
            let _ = nexus_abi::cap_close(clone);
            match e {
                nexus_abi::IpcError::QueueFull | nexus_abi::IpcError::NoSpace => Sent::Full,
                _ => Sent::Gone,
            }
        }
    }
}

/// One reply off the inbox without waiting: its length (cut to `out`) and the sender's kernel
/// id, or `None` when nothing waits. A capability a reply moves along is closed — no call
/// takes one.
pub(crate) fn recv_reply(out: &mut [u8]) -> Option<(usize, u64)> {
    let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
    let mut sid: u64 = 0;
    let flags = nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_TRUNCATE;
    let n =
        nexus_abi::ipc_recv_v2(CHILD_REPLY_RECV_SLOT, &mut hdr, out, &mut sid, flags, 0).ok()?;
    if hdr.flags & nexus_abi::ipc_hdr::CAP_MOVE != 0 {
        let _ = nexus_abi::cap_close(hdr.src);
    }
    Some((n.min(out.len()), sid))
}
