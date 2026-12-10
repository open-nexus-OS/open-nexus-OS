// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TASK-0043 P3 egress proof over the real seam: `TCP_CONNECT` requests (socket
//! contract v2, RFC-0105 §2) are decided by policyd against this subject's RFC-0091
//! `net.connect` profile (`10.0.2.0/24`, ports 53/80/443). A target outside the CIDR and one on
//! a refused port answer `DENY` from the seam (never dialled); an allowed target is admitted
//! (the reply carries a socket — the dial's outcome is the network's, an event later, and the
//! socket is closed at once). Under Learn mode the refusal is admitted by policyd's learn
//! collector (`OP_ABI_LEARN_STATS` +1). Markers are emitted only after the observed statuses.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! TEST_COVERAGE: this probe (QEMU `SELFTEST: egress deny/allow ok`);
//!   host tests/security_v2_host/
//! RFC: docs/rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md

use nexus_net::client::{CallError, TcpOptions};
use nexus_net::wire::{status, WireAddr};

use super::Net;
use crate::markers::emit_line;
use crate::os_lite::ipc::routing::route_with_retry;
use crate::os_lite::services;

/// One `TCP_CONNECT`; the stack's status (`OK` = admitted, the socket is closed again).
fn connect_status(net: &mut Net, ip: [u8; 4], port: u16) -> Result<u8, ()> {
    match net.session.tcp_connect(WireAddr { ip, port }, TcpOptions::default()) {
        Ok(s) => {
            net.close(s);
            Ok(status::OK)
        }
        Err(CallError::Status(s)) => Ok(s),
        Err(_) => Err(()),
    }
}

/// Runs the egress proofs (single-VM profile: QEMU user-net gateway 10.0.2.2).
pub(crate) fn egress_proofs(net: &mut Net) {
    // Outside the allowed CIDR, and inside the CIDR on a refused port.
    let cidr_deny = connect_status(net, [192, 168, 1, 1], 80);
    // 8090: inside the allowed CIDR, on no allowed port (8080-8082 are the
    // selftest's own exposures, reachable via the RFC-0092 hairpin).
    let port_deny = connect_status(net, [10, 0, 2, 2], 8090);
    if cidr_deny == Ok(status::DENY) && port_deny == Ok(status::DENY) {
        emit_line(crate::markers::M_SELFTEST_EGRESS_DENY_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_EGRESS_DENY_FAIL);
    }
    // Allowed tuple: the seam admits; whatever the dial does later, it is not DENY.
    match connect_status(net, [10, 0, 2, 2], 53) {
        Ok(s) if s != status::DENY => emit_line(crate::markers::M_SELFTEST_EGRESS_ALLOW_OK),
        _ => emit_line(crate::markers::M_SELFTEST_EGRESS_ALLOW_FAIL),
    }
    // Learn mode: the same refusal is admitted by policyd's collector (+1),
    // decision unchanged (still DENY at the seam). Refusals are never cached
    // by netstackd, so policyd sees this one.
    let learned = (|| {
        use nexus_abi::policyd::{ABI_MODE_ENFORCE, ABI_MODE_LEARN, STATUS_ALLOW};
        let policyd = route_with_retry("policyd").ok()?;
        let sid = nexus_abi::service_id_from_name(b"selftest-client");
        let profile = services::policyd::policyd_fetch_abi_profile(&policyd, sid).ok()?;
        let epoch = profile.epoch();
        if services::policyd::policyd_set_abi_mode(&policyd, sid, ABI_MODE_LEARN, epoch)
            != Ok(STATUS_ALLOW)
        {
            return None;
        }
        let before = services::policyd::policyd_abi_learn_stats(&policyd, sid).ok()?;
        let st = connect_status(net, [192, 168, 1, 2], 443);
        let after = services::policyd::policyd_abi_learn_stats(&policyd, sid).ok()?;
        let back = services::policyd::policyd_set_abi_mode(&policyd, sid, ABI_MODE_ENFORCE, epoch);
        Some(st == Ok(status::DENY) && after.1 == before.1 + 1 && back == Ok(STATUS_ALLOW))
    })();
    if learned == Some(true) {
        emit_line(crate::markers::M_SELFTEST_EGRESS_LEARN_COLLECTED_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_EGRESS_LEARN_COLLECTED_FAIL);
    }
}
