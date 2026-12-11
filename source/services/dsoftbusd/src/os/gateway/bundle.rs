// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The `bundle` bus stream (`remote.bundle.list`, RFC-0128 §7): an empty request;
//! dsoftbusd asks bundlemgrd `LIST` in bundlemgrd's CURRENT wire (`nexus_abi::bundlemgrd`, the
//! SSOT: `[B,N,1,OP_LIST]` → `[B,N,1,OP_LIST|0x80, status, count:u16le, 0]`) and answers with
//! that frame; the opener decodes it with the same SSOT decoder. bundlemgrd gates `LIST` by
//! `bundle.query`: dsoftbusd must hold that capability (policies/base.toml), else bundlemgrd
//! answers `STATUS_UNSUPPORTED` and the opener reports a FAIL.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU (`SELFTEST: remote query ok`)
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use alloc::vec::Vec;

use nexus_abi::bundlemgrd::{decode_list_rsp, encode_list, MAGIC0, MAGIC1};
use nexus_service_topology::slots::dsoftbusd as topo;

/// Serves one list: bundlemgrd's answer frame, or empty (the opener reads a FAIL).
pub(crate) fn serve(request: &[u8]) -> Vec<u8> {
    if !request.is_empty() {
        return Vec::new();
    }
    let mut req = [0u8; 4];
    encode_list(&mut req);
    let mut buf = [0u8; 64];
    nexus_ipc::exchange::call_matching(topo::BUNDLEMGRD.send, topo::REPLY, &req, &mut buf, |rsp| {
        (rsp.len() >= 2 && rsp[0] == MAGIC0 && rsp[1] == MAGIC1 && decode_list_rsp(rsp).is_some())
            .then(|| rsp.to_vec())
    })
    .unwrap_or_default()
}

/// `(status, count)` of the answer the opener received.
pub(crate) fn answer(rsp: &[u8]) -> Option<(u8, u16)> {
    decode_list_rsp(rsp)
}
