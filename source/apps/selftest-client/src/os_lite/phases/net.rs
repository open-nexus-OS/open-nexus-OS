// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Phase 10 of 12 — net: ONE socket contract v2 session (RFC-0105 §2,
//! `nexus_net::client`) for every net probe — the interface's address (`IF_INFO`/`ADDR`, os2vm
//! classification), the egress and ingress seams, the gateway, a loopback listen, the bulk
//! bench, ICMP echo and a DNS round trip (single-VM only; 2-VM mode defers the bus proofs to
//! `phases::remote`). The bus has no single-VM probe: a session needs a peer (RFC-0128).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — net slice; `REQUIRE_QEMU_DHCP=1` gates
//!   the ping/DNS proofs.
//!
//! `ctx.local_ip` and `ctx.os2vm` are written here and read by the remote phase, which takes
//! its os2vm role (node A / node B) from the address.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use crate::markers::emit_line;
use crate::os_lite::boot_cfg;
use crate::os_lite::context::PhaseCtx;
use crate::os_lite::net;
use crate::runtime_mode::RuntimeProfile;

pub(crate) fn run(ctx: &mut PhaseCtx) -> core::result::Result<(), ()> {
    if ctx.board {
        return board(ctx);
    }
    let mut session = net::Net::open();
    let addr = session.as_mut().and_then(net::local_addr::local_addr);
    ctx.local_ip = addr.map(|(ip, _)| ip);
    ctx.os2vm = matches!(ctx.local_ip, Some([10, 42, 0, _]));
    let info = addr.map(|(_, info)| info);

    match session.as_mut() {
        Some(n) if !ctx.os2vm => {
            // TASK-0043 P3: egress policy at the stack's seam (RFC-0091 `net.connect`).
            net::egress::egress_proofs(n);
            // RFC-0136: who drives the radio is told to a holder of `net.survey` alone.
            net::radio_join::deny_proof(n);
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
            // RFC-0131: the clock comes to run on network time (the lane's server, named by
            // `time.server` in bringup).
            if crate::os_lite::walltime::walltime_net_probe().is_ok() {
                emit_line(crate::markers::M_SELFTEST_WALLTIME_NET_OK);
            } else {
                emit_line(crate::markers::M_SELFTEST_WALLTIME_NET_FAIL);
            }
            // ADR-0112 (TASK-0194 P2): fetchd fetches from the lane's lab server over TLS — after
            // the clock is known, since a certificate's dates are checked against it.
            crate::os_lite::tls_fetch::tls_proofs(false);
            // The lane with the lab's peer alone: the network's speed (TASK-0249 P0), then the
            // driver ends under a transfer and comes back (RFC-0134, TASK-0377 P2). Last:
            // everything above ran on the driver of the boot.
            if boot_cfg::runtime_profile() == Some(RuntimeProfile::NetKill) {
                if let Some(peer) = net::lab_stream::peer(false) {
                    net::perf::perf(n, peer);
                    net::driver_restart::driver_restart_proof(n, false, peer);
                }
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
                crate::markers::M_SELFTEST_WALLTIME_NET_FAIL,
            ] {
                emit_line(m);
            }
            crate::os_lite::tls_fetch::fail_all();
        }
        None => {}
    }
    if let Some(n) = session {
        n.finish();
    }

    Ok(())
}

/// The board's net step (TASK-0138 P2): the lease from the desk's router is held and a name
/// resolves through the stack. The QEMU proofs above name user-net's hosts and are not run.
fn board(ctx: &mut PhaseCtx) -> core::result::Result<(), ()> {
    let mut session = net::Net::open();
    let addr = session.as_mut().and_then(net::local_addr::local_addr);
    ctx.local_ip = addr.map(|(ip, _)| ip);
    let resolved = match (session.as_mut(), addr) {
        (Some(n), Some(_)) => net::resolve::resolve_probe(n).is_ok(),
        _ => false,
    };
    emit_line(if resolved {
        crate::markers::M_SELFTEST_NET_RESOLVE_OK
    } else {
        crate::markers::M_SELFTEST_NET_RESOLVE_FAIL
    });
    // RFC-0131 (TASK-0299 P2): the clock comes to run on network time from the lease's server
    // or the default (no lab server on the board).
    emit_line(if crate::os_lite::walltime::walltime_net_probe().is_ok() {
        crate::markers::M_SELFTEST_WALLTIME_NET_OK
    } else {
        crate::markers::M_SELFTEST_WALLTIME_NET_FAIL
    });
    // TASK-0194 P2: the same fetches over Ethernet, from the desk's lab server (an image built
    // without its address says `skipped`).
    crate::os_lite::tls_fetch::tls_proofs(true);
    // An image built with the desk's address reads the network's speed (TASK-0249 P0) and then
    // ends the MAC's driver under a stream (TASK-0377 P2); any other does neither, silently.
    if let (Some(n), Some(peer)) = (session.as_mut(), net::lab_stream::peer(true)) {
        net::perf::perf(n, peer);
        net::driver_restart::driver_restart_proof(n, true, peer);
    }
    if let Some(n) = session {
        n.finish();
    }
    // TASK-0248 P2: the WiFi chip's driver and the SD host's owner end and come back.
    crate::os_lite::probes::wlan_restart::restart_proof();
    Ok(())
}
