// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TASK-0052 P1 (RFC-0092 Layer A) proof through the real seam: a `UDP_BIND` (socket
//! contract v2, RFC-0105 §2) to the NIC-facing address by a subject that is not the ingress
//! gateway is refused by policyd with `DENY` — `!cap-deny: enforcer=netstackd class=net.bind
//! port=<p> addr=any subject=0x…`. The loopback bind on the same port range is allowed by the
//! same profile (the loopback listeners of the gateway and bench probes). The marker is emitted
//! only after the observed status.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! TEST_COVERAGE: this probe (QEMU `SELFTEST: ingress deny ok`); host
//!   tests/security_v2_host/ (`test_reject_nonloopback_bind_without_intent`)
//! RFC: docs/rfcs/RFC-0092-service-exposure-contract-ingress-policy-ingressd.md

use nexus_net::client::CallError;
use nexus_net::wire::{status, WireAddr, LOG2_MIN};

use super::Net;
use crate::markers::emit_line;

/// A NIC-facing port the harness holds no exposure for.
const NIC_FACING_PORT: u16 = 40_000;

/// Runs the Layer-A proof (single-VM; `local_ip` = the interface address).
pub(crate) fn ingress_proofs(net: &mut Net, local_ip: Option<[u8; 4]>) {
    // The NIC-facing address: the interface's own IP (QEMU user-net 10.0.2.15 by default); a
    // bind there is `addr=any` at the seam.
    let ip = local_ip.unwrap_or([10, 0, 2, 15]);
    let at = WireAddr { ip, port: NIC_FACING_PORT };
    match net.session.udp_bind(at, LOG2_MIN, LOG2_MIN) {
        Err(CallError::Status(status::DENY)) => {
            emit_line(crate::markers::M_SELFTEST_INGRESS_DENY_OK)
        }
        Ok(sock) => {
            let _ = net.session.close(sock.handle());
            emit_line(crate::markers::M_SELFTEST_INGRESS_DENY_FAIL);
        }
        Err(_) => emit_line(crate::markers::M_SELFTEST_INGRESS_DENY_FAIL),
    }
}
