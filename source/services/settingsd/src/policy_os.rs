// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", feature = "os-lite"))]

//! CONTEXT: settingsd's question to policyd (RFC-0078 amendment 2026-12-17): does the sender
//! of a SET hold the key's write capability? One exchange over the declared leg
//! (`slots::settingsd::POLICYD`), no clock: the answer, or policyd's death, ends it.
//!
//! The reply inbox is the one the prefs PUT answers on. A PUT answer that arrives while this
//! exchange waits is not dropped: its outcome is handed back for the persister, which would
//! otherwise wait for an answer nobody holds any more.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the decision in `gate.rs` (host); QEMU `SELFTEST: net config denied ok` with
//!   `settingsd: set denied key=net.ethernet policy=deny` (the harness holds no `net.configure`)

use core::sync::atomic::{AtomicU32, Ordering};

use nexus_service_topology::slots::settingsd as slots;
use statefs::protocol as sf_proto;

use crate::gate::PolicyAnswer;

/// policyd's delegated capability check and its allow status (`nexus_ipc::policyd`).
const OP_CHECK_CAP_DELEGATED: u8 = 5;
const STATUS_ALLOW: u8 = 0;

/// Asks whether `sender` holds `cap`. `put_reply` receives the outcome of a prefs PUT whose
/// answer was read on the way.
pub(crate) fn ask(sender: u64, cap: &str, put_reply: &mut Option<bool>) -> PolicyAnswer {
    static NONCE: AtomicU32 = AtomicU32::new(1);
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let Some(frame) = nexus_ipc::policyd::encode_check_cap_delegated(nonce, sender, cap.as_bytes())
    else {
        return PolicyAnswer::Unreachable;
    };
    let mut buf = [0u8; 64];
    let status = nexus_ipc::exchange::call_matching(
        slots::POLICYD.send,
        slots::REPLY,
        &frame,
        &mut buf,
        |rsp| {
            if let Some(ok) = put_outcome(rsp) {
                *put_reply = Some(ok);
                return None;
            }
            nexus_ipc::policyd::decode_status_v2(rsp, OP_CHECK_CAP_DELEGATED, nonce)
        },
    );
    match status {
        Ok(STATUS_ALLOW) => PolicyAnswer::Allow,
        Ok(_) => PolicyAnswer::Deny,
        Err(_) => PolicyAnswer::Unreachable,
    }
}

/// A statefsd PUT answer's outcome (the status byte sits at offset 4 in v1 and v2).
pub(crate) fn put_outcome(frame: &[u8]) -> Option<bool> {
    (frame.len() >= 5
        && frame[0] == sf_proto::MAGIC0
        && frame[1] == sf_proto::MAGIC1
        && frame[3] == (sf_proto::OP_PUT | 0x80))
        .then(|| frame[4] == sf_proto::STATUS_OK)
}
