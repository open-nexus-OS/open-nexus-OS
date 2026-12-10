// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Phase 10 of 12 — net: ONE socket contract v2 session (RFC-0105 §2,
//! `nexus_net::client`) for every net probe — the interface's address (`IF_INFO`/`ADDR`, os2vm
//! classification), the egress and ingress seams, the gateway, a loopback listen, the bulk
//! bench, ICMP echo and a DNS round trip (single-VM only; 2-VM mode defers most network proofs
//! to `phases::remote`) — then the DSoftBus OS transport probe (TASK-0003; still on the bus's
//! own path until TASK-0370 P1).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — net / DSoftBus slice;
//!   `REQUIRE_DSOFTBUS=1` gates the QUIC subset, `REQUIRE_QEMU_DHCP=1` the ping/DNS proofs.
//!
//! `ctx.local_ip` and `ctx.os2vm` are written here and read by the remote phase to gate the
//! cross-VM proxy proof.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use crate::markers::emit_line;
use crate::os_lite::context::PhaseCtx;
use crate::os_lite::{dsoftbus, net};

pub(crate) fn run(ctx: &mut PhaseCtx) -> core::result::Result<(), ()> {
    let mut session = net::Net::open();
    let addr = session.as_mut().and_then(net::local_addr::local_addr);
    ctx.local_ip = addr.map(|(ip, _)| ip);
    ctx.os2vm = matches!(ctx.local_ip, Some([10, 42, 0, _]));
    let info = addr.map(|(_, info)| info);

    match session.as_mut() {
        Some(n) if !ctx.os2vm => {
            // TASK-0043 P3: egress policy at the stack's seam (RFC-0091 `net.connect`).
            net::egress::egress_proofs(n);
            // TASK-0052 P1: inbound default-deny — a non-gateway bind to the NIC-facing
            // address is refused at the seam (RFC-0092 Layer A).
            net::ingress::ingress_proofs(n, ctx.local_ip);
            // TASK-0375 P3: a loopback listen through the contract (left the stack).
            if net::tcp_listen::tcp_listen_probe(n) {
                emit_line(crate::markers::M_SELFTEST_NET_TCP_LISTEN_OK);
            }
            // TASK-0052 P3: Layer B — the gateway fronts the selftest's declared exposures
            // (allow / intent deny / cidr deny / rate) over the real stack.
            net::ingress_gateway::ingress_gateway_proofs(n, ctx.local_ip);
            // TASK-0375 P0/P3 (M3): the data path's throughput, before/after and window shape.
            net::bulk_tcp::bulk_tcp_bench(n);
            // TASK-0004: ICMP echo to the gateway `IF_INFO` names (left the stack).
            if net::icmp_ping::icmp_ping_probe(n, info.as_ref()).is_ok() {
                emit_line(crate::markers::M_SELFTEST_NET_PING_OK);
                emit_line(crate::markers::M_SELFTEST_ICMP_PING_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_ICMP_PING_FAIL);
            }
            // A DNS round trip to the name server `IF_INFO` names (left the stack).
            if net::udp_dns::udp_dns_probe(n, info.as_ref()).is_ok() {
                emit_line(crate::markers::M_SELFTEST_NET_UDP_DNS_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_NET_UDP_DNS_FAIL);
            }
        }
        Some(_) => {}
        None if !ctx.os2vm => {
            // No session: every proof that needs one fails, by name.
            for m in [
                crate::markers::M_SELFTEST_EGRESS_DENY_FAIL,
                crate::markers::M_SELFTEST_EGRESS_ALLOW_FAIL,
                crate::markers::M_SELFTEST_EGRESS_LEARN_COLLECTED_FAIL,
                crate::markers::M_SELFTEST_INGRESS_DENY_FAIL,
                crate::markers::M_SELFTEST_INGRESS_ALLOW_FAIL,
                crate::markers::M_SELFTEST_INGRESS_INTENT_DENY_FAIL,
                crate::markers::M_SELFTEST_INGRESS_CIDR_DENY_FAIL,
                crate::markers::M_SELFTEST_INGRESS_RATE_FAIL,
                crate::markers::M_SELFTEST_NET_BULK_TCP_FAIL,
                crate::markers::M_SELFTEST_ICMP_PING_FAIL,
                crate::markers::M_SELFTEST_NET_UDP_DNS_FAIL,
            ] {
                emit_line(m);
            }
        }
        None => {}
    }
    if let Some(n) = session {
        n.finish();
    }

    // TASK-0003: DSoftBus OS transport bring-up. Under os2vm mode, we rely on real cross-VM
    // discovery+sessions instead (TASK-0005), so skip this local-only probe.
    if !ctx.os2vm {
        if dsoftbus::quic_os::dsoftbus_os_transport_probe().is_ok() {
            emit_line(crate::markers::M_SELFTEST_DSOFTBUS_OS_CONNECT_OK);
            emit_line(crate::markers::M_SELFTEST_DSOFTBUS_PING_OK);
        } else {
            emit_line(crate::markers::M_SELFTEST_DSOFTBUS_OS_CONNECT_FAIL);
            emit_line(crate::markers::M_SELFTEST_DSOFTBUS_PING_FAIL);
        }
    }

    Ok(())
}
