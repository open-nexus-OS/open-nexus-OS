// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: settingsd's two blobs on statefsd (TASK-0025 step 3: the wire is `statefs`'): read once
//!   at the start through `statefs::client::StatefsClient`, written by RFC-0083's asynchronous path
//!   — a PUT is sent without waiting, its answer is drained later, `persist::Persister` decides when
//!   (moved out of os_lite.rs).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the decisions in `persist.rs` (host); QEMU `settingsd: persist ok`, a setting
//!   and a known network across a second boot
//!
//! INVARIANTS:
//! - `settingsd: persist ok|fail` fires only on an ACTUAL statefsd outcome: a PUT in flight
//!   reports nothing.
//! - A PUT in flight ends with statefsd's answer or its death, never with a clock.

use nexus_ipc::KernelClient;
use nexus_service_topology::slots::settingsd as slots;
use statefs::client::StatefsClient;
use statefs::protocol as sf_proto;
use statefs::StatefsError;

use crate::desk_os::Desk;
use crate::persist::{Action, Blob};

/// The preferences' key in statefsd's flat store. Stable across boots (a const), so the same
/// overrides load back every time. statefsd's journal engine accepts ONLY `/state/`-rooted keys.
const PREFS_KEY: &str = "/state/settingsd/prefs";
/// The known networks' key (RFC-0136).
const NETWORKS_KEY: &str = "/state/settingsd/networks";

const fn key(blob: Blob) -> &'static str {
    match blob {
        Blob::Prefs => PREFS_KEY,
        Blob::Networks => NETWORKS_KEY,
    }
}

/// Reads a blob: `Ok(None)` = the disk has none. The exchange waits for statefsd, so it is for the
/// start, and for a blob the start could not read.
pub(crate) fn load(blob: Blob) -> Result<Option<alloc::vec::Vec<u8>>, StatefsError> {
    // Declared slots are persistent and `KernelClient` never closes its slots: wrapping them here
    // is drop-safe.
    let client = |send| KernelClient::new_with_slots(send, slots::REPLY.recv);
    let (Ok(requests), Ok(reply)) = (client(slots::STATEFSD.send), client(slots::REPLY.send))
    else {
        return Err(StatefsError::IoError);
    };
    match StatefsClient::from_clients(requests, reply).get(key(blob)) {
        Ok(value) => Ok(Some(value)),
        Err(StatefsError::NotFound) => Ok(None),
        Err(err) => Err(err),
    }
}

/// One step of the persistence: takes a PUT's answer, then sends a due PUT of the CURRENT blob.
/// Its failure lines are bounded, so a dead statefsd cannot flood the UART while the backoff
/// retries for good.
pub(crate) fn pump(desk: &mut Desk) {
    while let Some(ok) = poll_put_reply(desk.persister.in_flight()) {
        desk.on_put_answer(ok);
    }
    let now = nexus_abi::nsec().unwrap_or(0);
    let Action::SendPut(blob) = desk.persister.poll(now) else { return };
    let sent = match blob {
        Blob::Prefs => send_put(blob, desk.registry.to_prefs_blob().as_bytes()),
        Blob::Networks => send_put(blob, &desk.networks.to_blob()),
    };
    if sent {
        desk.persister.on_put_sent(blob);
    } else {
        desk.persister.on_send_failed(now);
        if desk.persister.failures() <= 4 {
            let _ = nexus_abi::debug_println("settingsd: persist fail (send)");
        }
    }
}

/// Sends one PUT and returns whether the frame LEFT; the answer comes later, to
/// [`poll_put_reply`]. A refused send is the caller's backoff signal, never a spin.
fn send_put(blob: Blob, bytes: &[u8]) -> bool {
    let Ok(req) = sf_proto::encode_put_request(key(blob), bytes) else {
        return false;
    };
    // The exchange is STARTED here and collected later, so settingsd keeps serving while statefsd
    // commits (TASK-0054C P2-d). Queue space is waited for in the kernel (TASK-0324 P7-d).
    nexus_ipc::exchange::send_call(slots::STATEFSD.send, slots::REPLY, &req).is_ok()
}

/// Takes ONE PUT answer from the inbox, `None` when there is none. With a PUT in flight the inbox
/// is read EOF-opted (RFC-0079): statefsd holds the moved reply cap until it answers, so
/// `PeerClosed` with nothing queued means statefsd died — the PUT failed (`Some(false)`), no
/// clock decides it. Foreign frames are skipped, bounded.
fn poll_put_reply(in_flight: bool) -> Option<bool> {
    let eof = if in_flight { nexus_abi::IPC_SYS_EOF } else { 0 };
    for _ in 0..4 {
        let mut rh = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
        let mut buf = [0u8; 64]; // a PUT status reply is a handful of bytes
        match nexus_abi::ipc_recv_v1(
            slots::REPLY.recv,
            &mut rh,
            &mut buf,
            nexus_abi::IPC_SYS_NONBLOCK | nexus_abi::IPC_SYS_TRUNCATE | eof,
            0,
        ) {
            Ok(n) => {
                let outcome = put_outcome(&buf[..buf.len().min(n as usize)]);
                if outcome.is_some() {
                    return outcome;
                }
            }
            Err(nexus_abi::IpcError::PeerClosed) if in_flight => return Some(false),
            Err(_) => return None,
        }
    }
    None
}

/// A statefsd PUT answer's outcome (the status byte sits at offset 4 in v1 and v2). The inbox is
/// shared by every leg: whoever waits there for another answer hands a PUT's to the persister.
pub(crate) fn put_outcome(frame: &[u8]) -> Option<bool> {
    (frame.len() >= 5
        && frame[0] == sf_proto::MAGIC0
        && frame[1] == sf_proto::MAGIC1
        && frame[3] == (sf_proto::OP_PUT | 0x80))
        .then(|| frame[4] == sf_proto::STATUS_OK)
}
