// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! settingsd OS-lite runtime (TASK-0072 Phase 8, RFC-0083 reactive): binds
//! the settingsd server, loads its two blobs from statefsd at boot
//! (`desk_os.rs`, `store_os.rs`), and serves the typed `nexus_wire::settingsd`
//! protocol: GET/SET/WATCH here, the known networks' ops in `nets_os.rs`.
//! A SET is: validate → commit in memory → REPLY → notify watchers → mark
//! the blob dirty. Persistence is ASYNC (`persist::Persister` + NONBLOCK
//! statefsd PUT/reply-drain, coalesced, bounded backoff) — a client never
//! waits on statefsd, and the loop waits on ONE waitset (server + reply inbox + timer-notify):
//! a PUT in flight ends with statefsd's answer or its death, the persist floor/backoff with a
//! kernel one-shot timer (TASK-0324 P7-d; no recv timeout, no polling, no yield-spins).
//! OWNERS: @runtime
//! STATUS: Experimental
//! INVARIANTS:
//! - `settingsd: ready` emits once, after the boot prefs load
//! - `settingsd: load prefs (n=…)` = how many persisted overrides were applied
//! - `settingsd: set key=… value=…` fires only on a REAL change, BEFORE persist
//! - a persist failure never rolls back the validated in-memory value
//! - a fresh watcher receives its full matching state on registration (burst)
//! - a request that can carry a passphrase is wiped once it is answered
#![cfg(all(nexus_env = "os", feature = "os-lite"))]

use alloc::string::String;
use core::fmt;
use core::fmt::Write as _;

use nexus_abi::settingsd as wire;
use nexus_ipc::{KernelServer, Server as _, Wait};
use nexus_wire::settingsd::networks;
use zeroize::Zeroize;

use crate::desk_os::Desk;
use crate::persist::Blob;
use crate::registry::{SetError, SettingsRegistry};
use crate::{nets_os, store_os};
use nexus_service_topology::slots::settingsd as slots;

/// Result alias for the lite settingsd backend.
pub type SettingsdResult<T> = Result<T, SettingsdError>;

/// Errors surfaced by the lite settingsd backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsdError {
    /// IPC transport failure.
    Ipc(&'static str),
}

impl fmt::Display for SettingsdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ipc(what) => write!(f, "settingsd ipc: {what}"),
        }
    }
}

/// Kernel-IPC settingsd loop: loads persisted prefs, then serves GET/SET over
/// the typed wire protocol. The greeter/settings panel (windowd) is a client;
/// theme/font consumers read via GET and re-read on their own cadence.
pub fn service_main_loop() -> SettingsdResult<()> {
    let server = bind_server()?;
    let mut desk = Desk::open();

    let _ = nexus_service_entry::ready("settingsd: ready");
    nexus_abi::service_verdict_flush("settingsd");

    // ONE answer buffer: the longest answer is the known networks' list.
    let mut rsp = alloc::vec![0u8; networks::LIST_MAX_LEN];
    // TASK-0324 P7-d: ONE waitset over the server endpoint, the statefsd reply inbox (PUT
    // answers) and the timer-notify endpoint. A PUT in flight ends with statefsd's answer or
    // its death (EOF); the persist floor and the failure backoff are paced by a kernel
    // ONE-SHOT timer armed at the exact deadline — no recv timeout, no 50 ms tick.
    let waitset = build_waitset(&server);
    let mut timer = nexus_ipc::timer::NotifyTimer::bind(slots::TIMER).ok();
    if waitset.is_none() || timer.is_none() {
        let _ = nexus_abi::debug_println(
            "settingsd: FAIL waitset/timer (blocking on the server endpoint alone)",
        );
    }
    // ONE request buffer for the service lifetime: a receive allocates nothing, however many
    // requests arrive (TASK-0054C P2-g). Transport-capped, never truncates.
    let mut recv_frame = alloc::vec![0u8; nexus_abi::IPC_PAYLOAD_MAX];
    loop {
        // Persistence FIRST (drain PUT replies, send a due PUT) — it never blocks a client.
        store_os::pump(&mut desk);
        if let Some(t) = timer.as_mut() {
            t.arm_at(desk.persister.next_deadline_ns().unwrap_or(0));
        }
        let wait = if waitset.is_some() { Wait::NonBlocking } else { Wait::Blocking };
        for _ in 0..IPC_BATCH_LIMIT {
            match server.recv_request_with_header_into(wait, &mut recv_frame) {
                Ok((_hdr, frame_len, sender_service_id, reply)) => {
                    let frame = &recv_frame[..frame_len];
                    // OP_WATCH (RFC-0078/0083): the moved cap IS the subscription's
                    // push channel — keep it, never reply_and_close it. A fresh
                    // watcher immediately receives its full matching state
                    // (registration burst = the subscriber's boot restore).
                    if let Some((wire::OP_WATCH, prefix, _)) = wire::decode_request(frame) {
                        match reply {
                            Some(chan) if desk.watch(chan.slot(), prefix) => {}
                            refused => {
                                // No moved cap / table full: honest reject on the shared
                                // endpoint (the would-be subscriber's recv); a moved channel
                                // nobody will push into goes back.
                                if let Some(chan) = refused {
                                    chan.close();
                                }
                                let len =
                                    encode(wire::OP_WATCH, wire::STATUS_PERSIST_FAIL, "", &mut rsp);
                                let _ = server.send(&rsp[..len], Wait::NonBlocking);
                            }
                        }
                        continue;
                    }
                    let len = handle_request(frame, sender_service_id, &mut desk, &mut rsp);
                    let out = &rsp[..len];
                    // Answered AT ONCE, never parked for the next receive: this loop waits in a
                    // waitset (statefsd's answers, the persist timer), and an answer parked
                    // behind that wait — the last request of a batch — left its caller hanging
                    // until someone else called (TASK-0348: the eighth settings window's second
                    // read). A requester that is gone or not reading loses its answer, never
                    // the service: the reply never blocks.
                    match reply {
                        Some(reply) => {
                            let _ = reply.reply_and_close(out);
                        }
                        None => {
                            let _ = server.send(out, Wait::NonBlocking);
                        }
                    }
                    // This buffer lives as long as the service: no passphrase stays in it.
                    if recv_frame.get(3) == Some(&networks::OP_NET_SAVE) {
                        recv_frame[..frame_len].zeroize();
                    }
                }
                Err(nexus_ipc::IpcError::WouldBlock) => break,
                Err(nexus_ipc::IpcError::Disconnected) => {
                    return Err(SettingsdError::Ipc("disconnected"))
                }
                Err(_) => return Err(SettingsdError::Ipc("recv")),
            }
            if waitset.is_none() {
                break;
            }
        }
        // WAIT — no clock. A timer frame means the one-shot fired (the kernel disarmed it).
        if let Some(ws) = waitset {
            let _ = nexus_abi::waitset_wait(ws, 0);
            if let Some(t) = timer.as_mut() {
                t.drain();
            }
        }
    }
}

/// Requests served per pass before the loop returns to its other waitset members.
const IPC_BATCH_LIMIT: usize = 32;

/// The loop's waitset (TASK-0324 P7-d): its server endpoint, the statefsd reply inbox and the
/// timer-notify endpoint — declared slots, so the members exist before this task runs.
fn build_waitset(server: &KernelServer) -> Option<u32> {
    let ws = nexus_abi::waitset_create().ok()?;
    let (server_recv, _) = server.slots();
    for slot in [server_recv, slots::REPLY.recv, slots::TIMER_RECV] {
        nexus_abi::waitset_add(ws, slot).ok()?;
    }
    Some(ws)
}

/// Serves one request frame into `rsp`; returns the response length.
///
/// RFC-0083 ordering on a changed SET: commit in memory → notify watchers
/// (NONBLOCK, µs) → mark the blob dirty → return the reply. The client's
/// reply is NEVER gated behind statefsd — the persist pump handles that
/// asynchronously with coalescing and backoff.
fn handle_request(frame: &[u8], sender: u64, desk: &mut Desk, rsp: &mut [u8]) -> usize {
    if let Some(op) = frame.get(3).copied().filter(|op| networks::is_op(*op)) {
        return nets_os::handle(desk, sender, op, frame, rsp);
    }
    let Some((op, key, value)) = wire::decode_request(frame) else {
        // Pre-protocol / malformed frame: honest malformed header (GET-shaped).
        return encode(wire::OP_GET, wire::STATUS_MALFORMED, "", rsp);
    };
    match op {
        wire::OP_GET => match desk.registry.get(key) {
            Some(v) => encode(op, wire::STATUS_OK, v, rsp),
            None => encode(op, wire::STATUS_UNKNOWN_KEY, "", rsp),
        },
        wire::OP_SET => {
            // RFC-0078 amendment 2026-12-17: a key with a write capability is set only by a
            // sender policyd allows it for — decided BEFORE anything changes (`gate.rs`). The
            // line names the cause: a deny, a policyd that could not be asked, no sender.
            if let Err(why) = desk.may(SettingsRegistry::write_cap(key), sender) {
                let mut line = String::new();
                let _ = write!(
                    line,
                    "settingsd: set denied key={key} policy={} sender=0x{sender:016x}",
                    why.word()
                );
                let _ = nexus_abi::debug_println(&line);
                return encode(op, wire::STATUS_DENIED, "", rsp);
            }
            match desk.registry.set(key, value) {
                Ok(changed) => {
                    if changed {
                        let mut line = String::new();
                        let _ = write!(line, "settingsd: set key={key} value={value}");
                        let _ = nexus_abi::debug_println(&line);
                        desk.tell(key);
                        desk.persister.mark_dirty(Blob::Prefs);
                    }
                    // Echo the now-current value (the validated new one).
                    let current = desk.registry.get(key).unwrap_or(value);
                    encode(op, wire::STATUS_OK, current, rsp)
                }
                Err(SetError::UnknownKey) => encode(op, wire::STATUS_UNKNOWN_KEY, "", rsp),
                Err(SetError::InvalidValue) => encode(op, wire::STATUS_INVALID_VALUE, "", rsp),
            }
        }
        // Unknown op: honest unsupported (reuse INVALID_VALUE's slot is wrong;
        // answer a malformed header so clients don't mistake it for a value).
        _ => encode(op, wire::STATUS_MALFORMED, "", rsp),
    }
}

/// Encode a settingsd response into `rsp`, returning its length. Values that
/// somehow exceed the frame are clamped (never a panic).
fn encode(op: u8, status: u8, value: &str, rsp: &mut [u8]) -> usize {
    // Reserve 7 header bytes; clamp the value to what fits + the u8 length field.
    let max_val = (rsp.len() - 7).min(u8::MAX as usize);
    let v = &value.as_bytes()[..value.len().min(max_val)];
    let v = core::str::from_utf8(v).unwrap_or("");
    wire::encode_response(op, status, v, rsp).unwrap_or_else(|| {
        // Unreachable given the clamp, but never panic — emit a bare header.
        rsp[0] = wire::MAGIC0;
        rsp[1] = wire::MAGIC1;
        rsp[2] = wire::VERSION;
        rsp[3] = op | 0x80;
        rsp[4] = wire::STATUS_MALFORMED;
        rsp[5] = wire::TYPE_TEXT;
        rsp[6] = 0;
        7
    })
}

/// Bind the server endpoint: the declared slots init's arm pinned before resume (no route
/// ask — asks have no clock since TASK-0324 P7-b, and a start-up ask can deadlock init).
fn bind_server() -> SettingsdResult<KernelServer> {
    let slots = nexus_service_topology::slots::settingsd::SERVER;
    KernelServer::new_with_slots(slots.recv, slots.send).map_err(|_| SettingsdError::Ipc("bind"))
}
