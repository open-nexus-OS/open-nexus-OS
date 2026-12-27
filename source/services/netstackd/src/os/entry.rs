// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: netstackd on the OS: the readiness marker, the kernel half of the seam ([`Os`]) and
//! the ONE declaration of what the service waits for — its request endpoint, the device's
//! notify endpoint, one `Protocol` deadline (the engine's `poll_at` and the stack's give-ups,
//! slack 1 ms) and the drained hook (`turn::drained`). Nothing else in the service blocks.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU (the network lanes); everything this file calls is host-tested
//! ADR: docs/adr/0106-the-network-driver-and-the-sockets-share-memory-with-the-stack-never-a-capability-to-each-other.md
//!
//! INVARIANTS:
//! - Every send of the stack is non-blocking: a client or driver that does not read loses its
//!   own frame, never the stack's turn.
//! - A reply that hands out a socket and cannot be delivered closes that socket.
//! - The moved capability of a request is answered on, kept by the stack, or closed — exactly
//!   one of the three.
//! - A reply's capability is a CLONE (a socket object, `DEVICE_NOTIFY`, the radio's desk),
//!   closed here if it cannot be sent; the stack's own is never moved out.

use alloc::boxed::Box;

use nexus_abi::settingsd as swire;
use nexus_ipc::exchange;
use nexus_ipc::policyd::{abi_eval_on, check_cap_on, CapDecision, PolicySlots};
use nexus_ipc::service_loop::{
    DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
use nexus_ipc::{IpcError, ReplyCap};
use nexus_net_os::engine::NicId;
use nexus_net_os::store::SharedObject;
use nexus_service_topology::slots;

use super::control::{Incoming, Moved, Reply};
use super::ifaces::SWITCH_KEYS;
use super::state::{Cap, Stack, Sys};
use super::turn;

/// The kernel's tag of a memory object capability (`CapQuery::kind_tag`).
const KIND_VMO: u32 = 1;

/// policyd's request endpoint + this service's `@reply` pair, pinned by init into the slots the
/// topology declares. An enforcement seam never routes dynamically from its loop.
const POLICY_SLOTS: PolicySlots = {
    use slots::netstackd::{POLICYD, REPLY};
    PolicySlots { send: POLICYD.send, reply_send: REPLY.send, reply_recv: REPLY.recv }
};

/// The kernel half of the seam.
struct Os {
    /// The clock at the last request or turn (what a refused `nsec` falls back to).
    now: u64,
}

impl Sys for Os {
    fn line(&mut self, text: &str) {
        let _ = nexus_abi::debug_println(text);
    }

    fn witness(&mut self, text: &str) {
        let _ = nexus_abi::debug_write(text.as_bytes());
        let _ = nexus_abi::debug_write(b"\n");
    }

    fn notify(&mut self, endpoint: Cap) -> bool {
        // A full queue already holds a wake; only a peer that is gone is a failure.
        !matches!(
            exchange::send_nonblocking(endpoint, &[1]),
            Err(IpcError::Disconnected | IpcError::Stale)
        )
    }

    fn close(&mut self, cap: Cap) {
        let _ = nexus_abi::cap_close(cap);
    }

    fn object_len(&mut self, cap: Cap) -> Option<usize> {
        let mut info = nexus_abi::CapQuery::default();
        nexus_abi::cap_query(cap, &mut info).ok()?;
        (info.kind_tag == KIND_VMO).then_some(usize::try_from(info.len).ok()?)
    }

    fn map_device(&mut self, cap: Cap, len: usize) -> Option<SharedObject> {
        SharedObject::map(cap, len).ok()
    }

    fn open_answer(&mut self, endpoint: Cap, answer: &[u8], object: Option<&SharedObject>) -> bool {
        let Some(object) = object else {
            return exchange::send_nonblocking(endpoint, answer).is_ok();
        };
        let Ok(clone) = nexus_abi::cap_clone(object.handle()) else { return false };
        let sent = exchange::send_with_cap_nonblocking(endpoint, answer, clone).is_ok();
        if !sent {
            let _ = nexus_abi::cap_close(clone);
        }
        sent
    }

    fn policy(
        &mut self,
        subject: u64,
        class: u8,
        addr_class: u8,
        port: u16,
        addr: [u8; 4],
    ) -> Option<u8> {
        let slots = POLICY_SLOTS;
        abi_eval_on(
            slots.send,
            slots.reply_send,
            slots.reply_recv,
            subject,
            class,
            addr_class,
            port,
            u32::from_be_bytes(addr),
            0,
            0,
            b"",
        )
    }

    fn may(&mut self, subject: u64, cap: &str) -> bool {
        let slots = POLICY_SLOTS;
        // Blocks for policyd's answer, as `policy` does; anything but a yes is a no.
        matches!(
            check_cap_on(slots.send, slots.reply_send, slots.reply_recv, subject, cap.as_bytes()),
            CapDecision::Allow
        )
    }

    fn settled(&mut self) {
        nexus_abi::service_verdict_flush("netstackd");
    }
}

fn clock(state: &mut Stack<Os>) -> u64 {
    let now = nexus_abi::nsec().unwrap_or(state.sys().now);
    state.sys_mut().now = now;
    now
}

/// Sends `reply` on the requester's inbox, with a clone of the object it hands out. `false` =
/// the requester did not get it.
fn deliver(state: &Stack<Os>, inbox: &ReplyCap, reply: &Reply) -> bool {
    let object = match reply.moved {
        Moved::None => {
            return exchange::send_nonblocking(inbox.slot(), reply.bytes()).is_ok();
        }
        Moved::Tcp(r) => state.engine().tcp_object(r).map(|o| o.handle()),
        Moved::Udp(id) => state.engine().udp_object(id).map(|o| o.handle()),
        Moved::DeviceNotify => Some(slots::netstackd::DEVICE_NOTIFY.send),
        // The held desk is cloned like the others; the stack's own stays in its slot.
        Moved::Desk(nic) => state.desk(nic).map(|(_, held)| held),
    };
    let Some(Ok(clone)) = object.map(nexus_abi::cap_clone) else { return false };
    let sent = exchange::send_with_cap_nonblocking(inbox.slot(), reply.bytes(), clone).is_ok();
    if !sent {
        let _ = nexus_abi::cap_close(clone);
    }
    sent
}

fn on_request(state: &mut Stack<Os>, request: &Request<'_>, responder: &mut Responder<'_>) {
    let now = clock(state);
    let cap = responder.take_cap();
    let incoming = Incoming {
        sender: request.sender_service_id,
        frame: request.frame,
        cap: cap.as_ref().map(ReplyCap::slot),
    };
    let outcome = state.on_request(now, incoming);
    let inbox = match cap {
        // The stack kept the capability or closed it.
        Some(_) if outcome.cap_taken => None,
        other => other,
    };
    let delivered = match (&inbox, &outcome.reply) {
        (Some(inbox), Some(reply)) => deliver(state, inbox, reply),
        _ => false,
    };
    if let Some(inbox) = inbox {
        inbox.close();
    }
    if let (false, Some(reply)) = (delivered, &outcome.reply) {
        state.reply_lost(now, reply);
    }
}

/// The device's notify carries no data: the hook reads the rings.
fn on_device(_state: &mut Stack<Os>, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {}

/// Subscribes one interface's switch (RFC-0105 amendment 2026-12-17): a SEND half of the
/// declared watch channel moves to settingsd, whose registration burst is the start value. One
/// watch per key — the records below `net.wlan.` are the driver's. `false` = this system has
/// no settings to follow.
fn watch_switch(key: &str) -> bool {
    let mut req = [0u8; 72];
    let Some(n) = swire::encode_watch_req(key, &mut req) else { return false };
    let Ok(cap) = nexus_abi::cap_clone(slots::netstackd::WATCH.send) else { return false };
    let sent = exchange::send_with_cap(slots::netstackd::SETTINGSD.send, &req[..n], cap).is_ok();
    if !sent {
        let _ = nexus_abi::cap_close(cap);
    }
    sent
}

/// A settingsd event on the watch channel (only settingsd holds its SEND half): a switch.
/// The turn that follows this wake acts on it.
fn on_setting(state: &mut Stack<Os>, _hdr: &nexus_abi::MsgHeader, frame: &[u8]) {
    let Some((_flags, key, value)) = swire::decode_event(frame) else { return };
    state.on_setting(key, value);
}

fn on_drained(state: &mut Stack<Os>, now: u64) -> nexus_ipc::service_loop::AfterDrain {
    state.sys_mut().now = now;
    turn::drained(state, now)
}

/// The service: ready, then the loop. Never returns.
pub fn service_main() -> core::result::Result<(), ()> {
    // Fold the bring-up lines into one verdict line in interactive boots; flushed when the
    // network is up for the first time (`Sys::settled`). Proof boots print everything raw.
    nexus_abi::service_verdict_arm();
    // "The process reached entry and serves": the network's own readiness is the address
    // markers and `SELFTEST: net iface ok`, each written when it is true.
    let _ = nexus_service_entry::ready("netstackd: ready");
    let now = nexus_abi::nsec().unwrap_or(0);
    // The library's ISNs and ports: the boot clock, spread.
    let seed = now.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (now >> 17);
    let mut state = Box::new(Stack::new(Os { now }, seed));
    // The boot-proof witness that `net.connect` / `net.bind` are enforced from here on: every
    // op below passes `authz` (RFC-0091).
    state.sys_mut().witness("net-egress: enforced (netstackd policy seam on)");
    // Each interface's switch: held until the settings say its value, on where there are none.
    for nic in NicId::ALL {
        state.admin_start(nic, watch_switch(SWITCH_KEYS[nic.idx()]));
    }
    ServiceLoop::new("netstackd", slots::netstackd::SERVER, on_request)
        .with_notifies([
            NotifySource { recv_slot: slots::netstackd::DEVICE_NOTIFY.recv, on_frame: on_device },
            NotifySource { recv_slot: slots::netstackd::WATCH.recv, on_frame: on_setting },
        ])
        .with_deadlines(
            slots::netstackd::TIMER,
            [DeadlineSource {
                // RFC-0105 §2 "Timers": the library's `poll_at` over both interfaces (retransmit,
                // DHCP T1/T2, keep-alive) and the protocol give-ups (`PING`, `TCP_CONNECT`'s
                // `give_up_ms`, a closed socket's FIN).
                kind: DeadlineKind::Protocol,
                slack_ns: 1_000_000,
                next: |s: &Stack<Os>| s.next_deadline(),
                run: |s: &mut Stack<Os>, _now| s.deadline_taken(),
            }],
        )
        .on_drained(on_drained)
        .run(&mut state)
}
