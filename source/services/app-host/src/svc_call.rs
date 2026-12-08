// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The fixed-slot transport every `svc.*` call rides over the child's provisioned `@reply`
//! inbox (child slots 10/9): a fresh SEND clone of the inbox moved with each request, the
//! service answering on it.
//!
//! - [`send_call`] sends a request WITHOUT waiting (TASK-0367 P5): the reply arrives later on
//!   the inbox, a member of the loop's waitset, and [`recv_reply`] takes it with the sender's
//!   kernel id — the id is what names the call (`svc_calls.rs`), never a payload field.
//! - [`call_blocking`] is the one exchange that waits (`nexus_ipc::exchange::call_into`): left
//!   only before the event loop is armed (the boot's initial effects) and for the app record at
//!   a close (`probe/persist.rs`) and the wall clock (`time_client.rs`), each timed by the
//!   `apphost: ui wait` line.
//!
//! No deadline anywhere (RFC-0093 §7): a reply or the service's death ends an exchange.

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use crate::svc_calls::Sent;
use nexus_sdk_routes::{CHILD_REPLY_RECV_SLOT, CHILD_REPLY_SEND_SLOT};
use nexus_service_topology::SlotPair;

/// The inbox a reply arrives on (the loop's waitset member).
pub(crate) const REPLY_RECV: u32 = CHILD_REPLY_RECV_SLOT;

/// Request/reply that waits for the answer. Returns the reply length, or `None` on any
/// send/recv failure (the caller renders the `Err` arm).
pub(crate) fn call_blocking(service_send_slot: u32, req: &[u8], resp: &mut [u8]) -> Option<usize> {
    let reply = SlotPair::new(CHILD_REPLY_SEND_SLOT, CHILD_REPLY_RECV_SLOT);
    let n = crate::ui_wait::timed(crate::ui_wait::Site::Blocking, || {
        nexus_ipc::exchange::call_into(service_send_slot, reply, req, resp).ok()
    })?;
    Some(n.min(resp.len()))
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
