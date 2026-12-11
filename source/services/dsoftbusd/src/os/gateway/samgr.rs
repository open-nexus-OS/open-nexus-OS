// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The `samgr` bus stream (`remote.samgr.resolve`, RFC-0128 §7): the request is a
//! service name (1..=48 bytes); dsoftbusd, as the deputy of the authorized remote principal,
//! asks samgrd `RESOLVE_STATUS` on its declared leg and answers with samgrd's frame
//! `[S, M, 1, 6|0x80, status, …]` — a status, never a capability slot (TASK-0005).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU (`SELFTEST: remote resolve ok`)
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use alloc::vec::Vec;

use nexus_service_topology::slots::dsoftbusd as topo;

const MAGIC0: u8 = b'S';
const MAGIC1: u8 = b'M';
const VERSION: u8 = 1;
const OP_RESOLVE_STATUS: u8 = 6;
/// samgrd's own bound on a name.
const MAX_NAME: usize = nexus_abi::routing::MAX_SERVICE_NAME_LEN;

/// The frame dsoftbusd asks samgrd for `name` (`None`: not a name samgrd takes).
pub(crate) fn resolve_frame(name: &[u8]) -> Option<Vec<u8>> {
    if name.is_empty() || name.len() > MAX_NAME {
        return None;
    }
    let mut req = Vec::with_capacity(5 + name.len());
    req.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, OP_RESOLVE_STATUS, name.len() as u8]);
    req.extend_from_slice(name);
    Some(req)
}

/// Serves one resolve: samgrd's answer frame, or empty (the opener reads a FAIL).
pub(crate) fn serve(request: &[u8]) -> Vec<u8> {
    let Some(req) = resolve_frame(request) else { return Vec::new() };
    let mut buf = [0u8; 64];
    nexus_ipc::exchange::call_matching(topo::SAMGRD.send, topo::REPLY, &req, &mut buf, |rsp| {
        is_resolve_answer(rsp).then(|| rsp.to_vec())
    })
    .unwrap_or_default()
}

/// samgrd's `RESOLVE_STATUS` answer frame (magic, version, op).
pub(crate) fn is_resolve_answer(rsp: &[u8]) -> bool {
    rsp.len() >= 5
        && rsp[0] == MAGIC0
        && rsp[1] == MAGIC1
        && rsp[2] == VERSION
        && rsp[3] == OP_RESOLVE_STATUS | 0x80
}

/// The status byte of an answer the opener received (`None`: not samgrd's answer).
pub(crate) fn answer_status(rsp: &[u8]) -> Option<u8> {
    is_resolve_answer(rsp).then(|| rsp[4])
}
