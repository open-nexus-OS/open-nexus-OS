// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Route-reply delivery for init's responder (RFC-0093 §1, TASK-0324 P3): ONE
//! nonce-echoed reply per ask, never blocking and loud on a drop, plus the resume path that
//! answers parked asks once their target's routes are re-provisioned. A reply that meets a
//! full client queue is owed in a bounded outbox and leaves when the kernel's writable member
//! reports room (TASK-0370 P0, RFC-0033 amendment 2026-10-21) — init never retries on a yield.
//! OWNERS: @runtime
//! STATUS: Production (TASK-0324 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: `route_park` + `reply_outbox` unit tests + QEMU ladders (`init: route
//! resumed`, restart lanes)

use crate::bootstrap::CtrlChannel;
use crate::reply_outbox::{Attempt, Owed, ReplyOutbox, FRAME_LEN};

/// One non-blocking send of a reply frame on a channel's reply queue.
fn try_send(chan: &CtrlChannel, frame: &[u8; FRAME_LEN]) -> Attempt {
    let rh = nexus_abi::MsgHeader::new(0, 0, 0, 0, FRAME_LEN as u32);
    match nexus_abi::ipc_send_v1(
        chan.ctrl_rsp_parent_slot,
        &rh,
        frame,
        nexus_abi::IPC_SYS_NONBLOCK,
        0,
    ) {
        Ok(_) => Attempt::Sent,
        Err(nexus_abi::IpcError::QueueFull) => Attempt::Full,
        Err(_) => Attempt::Dead,
    }
}

fn say_dropped(chan: &CtrlChannel) {
    crate::bootstrap::diag::emit_marker_atomic(
        &[b"init: FAIL route reply drop svc=", chan.svc_name.as_bytes()],
        None,
    );
}

/// The responder's route replies: sent at once when the client's queue has room, owed in a
/// bounded outbox when it has none. The responder's waitset wakes it for an owed reply — the
/// channel's reply SEND slot is its writable member, armed while the channel owes.
pub(crate) struct RouteReplies {
    outbox: ReplyOutbox,
    waitset: Option<u32>,
    /// A refused arm (the waitset is at its member bound) is said once, not per pass.
    arm_refused_said: bool,
}

impl RouteReplies {
    pub(crate) fn new(waitset: Option<u32>) -> Self {
        Self { outbox: ReplyOutbox::new(), waitset, arm_refused_said: false }
    }

    /// Sends ONE nonce-echoed route reply (RFC-0093 §1), or owes it.
    ///
    /// One non-blocking attempt, never a wait on the client: a full queue puts the reply
    /// behind what the channel is already owed (ask order holds) and arms the writable
    /// member. A reply is dropped — LOUDLY, the client would otherwise wait for an answer
    /// that never comes — only when the client is gone or the outbox is at its bound.
    pub(crate) fn send(
        &mut self,
        chan_idx: usize,
        chan: &CtrlChannel,
        status: u8,
        send_slot: u32,
        recv_slot: u32,
        nonce: u32,
    ) {
        let base = nexus_abi::routing::encode_route_rsp(status, send_slot, recv_slot);
        let mut frame = [0u8; FRAME_LEN];
        frame[..13].copy_from_slice(&base);
        frame[13..17].copy_from_slice(&nonce.to_le_bytes());
        // The channel list is far below u16 (one channel per service); an index that does
        // not fit names no channel the outbox could flush to.
        let Ok(chan_at) = u16::try_from(chan_idx) else {
            say_dropped(chan);
            return;
        };
        // A channel that already owes sends nothing directly: this reply must not overtake.
        if !self.outbox.owes(chan_at) {
            match try_send(chan, &frame) {
                Attempt::Sent => return,
                Attempt::Full => {}
                Attempt::Dead | Attempt::Stale => {
                    say_dropped(chan);
                    return;
                }
            }
        }
        if self.outbox.push(Owed { chan: chan_at, pid: chan.pid, frame }).is_err() {
            say_dropped(chan);
            return;
        }
        self.arm(chan);
    }

    /// Sends what is owed, oldest first, as far as each client's queue has room; a channel
    /// that still owes is armed again. Called at the top of every responder pass, so a
    /// refused arm costs latency (the next wake of any kind), never the reply.
    pub(crate) fn flush(&mut self, ctrl_channels: &[CtrlChannel]) {
        if self.outbox.is_empty() {
            return;
        }
        let waitset = self.waitset;
        let mut arm_refused: Option<&CtrlChannel> = None;
        self.outbox.flush(
            |owed| match ctrl_channels.get(owed.chan as usize) {
                // A respawned service holds the channel: it never asked for this reply.
                Some(chan) if chan.pid == owed.pid => try_send(chan, &owed.frame),
                _ => Attempt::Stale,
            },
            |chan_at| {
                if let Some(chan) = ctrl_channels.get(chan_at as usize) {
                    if !arm_writable(waitset, chan) {
                        arm_refused = Some(chan);
                    }
                }
            },
        );
        if let Some(chan) = arm_refused {
            self.say_arm_refused(chan);
        }
    }

    fn arm(&mut self, chan: &CtrlChannel) {
        if !arm_writable(self.waitset, chan) {
            self.say_arm_refused(chan);
        }
    }

    fn say_arm_refused(&mut self, chan: &CtrlChannel) {
        if self.arm_refused_said {
            return;
        }
        self.arm_refused_said = true;
        crate::bootstrap::diag::emit_marker_atomic(
            &[
                b"init: FAIL responder waitset arm (reply waits a pass) svc=",
                chan.svc_name.as_bytes(),
            ],
            None,
        );
    }
}

/// Arms the channel's reply queue as a writable member of the responder's waitset: one wake
/// when it has room again, or when no receiver is left (the next send then learns the death).
/// Without a waitset there is nothing to arm — the responder already said so and parked.
fn arm_writable(waitset: Option<u32>, chan: &CtrlChannel) -> bool {
    match waitset {
        Some(ws) => nexus_abi::waitset_arm_writable(ws, chan.ctrl_rsp_parent_slot).is_ok(),
        None => true,
    }
}

/// Refuses a nonce-less route ask (RFC-0093 §1). The reply carries no nonce because the ask
/// carried none — a v1-shaped `STATUS_MALFORMED` frame is the only honest answer, and the
/// `!route-malformed` witness names the requester.
pub(crate) fn send_route_malformed(chan: &CtrlChannel) {
    let rsp = nexus_abi::routing::encode_route_rsp(nexus_abi::routing::STATUS_MALFORMED, 0, 0);
    let rh = nexus_abi::MsgHeader::new(0, 0, 0, 0, rsp.len() as u32);
    let _ = nexus_abi::ipc_send_v1(
        chan.ctrl_rsp_parent_slot,
        &rh,
        &rsp,
        nexus_abi::IPC_SYS_NONBLOCK,
        0,
    );
}

/// Answers every parked ask whose target is no longer waited for: the supervisor re-provisioned
/// its routes, or gave it up. Exactly one reply per parked ask — RFC-0093 §1.
pub(crate) fn answer_parked_routes(
    replies: &mut RouteReplies,
    park: &mut crate::route_park::RoutePark,
    ctrl_channels: &[CtrlChannel],
    route_table: &crate::route_table::RouteTable,
) {
    if park.is_empty() {
        return;
    }
    let mut resolved = [crate::route_park::ParkedRoute {
        chan: 0,
        target: crate::service_topology::ServiceId::Vfsd,
        nonce: 0,
    }; 8];
    let n = park.take_resolved(|target| !route_table.is_stale(target), &mut resolved);
    for ask in &resolved[..n] {
        let Some(chan) = ctrl_channels.get(ask.chan as usize) else {
            continue;
        };
        let (line, status, send_slot, recv_slot): (&[u8], _, _, _) = match route_table
            .lookup_by_name(chan.svc_name.as_bytes(), ask.target.name().as_bytes())
        {
            Ok(route) => (
                b"init: route resumed svc=",
                nexus_abi::routing::STATUS_OK,
                route.send.slot,
                route.recv.slot,
            ),
            Err(crate::route_table::RouteError::TargetGone) => {
                (b"init: route given up svc=", nexus_abi::routing::STATUS_STALE, 0, 0)
            }
            Err(_) => (b"init: route lost svc=", nexus_abi::routing::STATUS_NOT_FOUND, 0, 0),
        };
        crate::bootstrap::diag::emit_marker_atomic(
            &[line, chan.svc_name.as_bytes(), b" -> ", ask.target.name().as_bytes()],
            None,
        );
        replies.send(ask.chan as usize, chan, status, send_slot, recv_slot, ask.nonce);
    }
}
