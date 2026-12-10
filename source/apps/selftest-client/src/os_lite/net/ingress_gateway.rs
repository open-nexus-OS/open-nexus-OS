// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: TASK-0052 P3 (RFC-0092 Layer B) proofs through the real gateway and the real stack
//! (socket contract v2, RFC-0105 §2). The selftest owns three declared exposures
//! (`policies/base.toml`), listens on their loopback backends (127.0.0.1), registers each intent
//! with ingressd by kernel identity, then connects to its own exposed ports over the interface
//! address (the stack hairpins onto the gateway's NIC-facing listener):
//! - 8080: bytes cross gateway → backend and back (`ingress allow ok`);
//! - an undeclared port: the intent is refused, reason=policy (`ingress intent deny ok`);
//! - 8081: the allow-list excludes the interface address, the gateway closes the accepted
//!   connection — observed as end-of-stream (`ingress cidr deny ok`);
//! - 8082: burst 2 at 1/s — the third connection is closed (`ingress rate ok`).
//! Every marker is emitted only after the observed behaviour. Each step waits for its socket
//! event (`CONNECTED`, `ACCEPTED`, `READABLE`, `CLOSED`) beside the harness's FAIL witness —
//! no retry, no yield; the ingressd intent is one exchange (the answer or ingressd's death).
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! TEST_COVERAGE: QEMU (`SELFTEST: ingress allow|intent deny|cidr deny|rate ok`);
//!   host tests/ingress_host/ (the same verdicts on the core)
//! RFC: docs/rfcs/RFC-0092-service-exposure-contract-ingress-policy-ingressd.md

use nexus_ipc::KernelClient;
use nexus_net::client::{Listener, Tcp, TcpOptions};
use nexus_net::layout::event;
use nexus_net::wire::WireAddr;
use nexus_service_topology::slots::selftest_client::REPLY;

use super::Net;
use crate::markers::emit_line;

// ingressd wire v1 (RFC-0092 §3).
const IG_MAGIC0: u8 = b'I';
const IG_MAGIC1: u8 = b'G';
const IG_VERSION: u8 = 1;
const OP_EXPOSE: u8 = 1;
const PROTO_TCP: u8 = 0;
const IG_STATUS_ALLOW: u8 = 0;
const IG_STATUS_DENY: u8 = 1;
const REASON_POLICY: u8 = 1;

/// Declared in `policies/base.toml` (`[[expose."selftest-client"]]`).
const ALLOW_PORT: u16 = 8080;
const ALLOW_BACKEND: u16 = 18_080;
const CIDR_PORT: u16 = 8081;
const CIDR_BACKEND: u16 = 18_081;
const RATE_PORT: u16 = 8082;
const RATE_BACKEND: u16 = 18_082;
/// Not declared anywhere: the intent must be refused.
const UNDECLARED_PORT: u16 = 8099;

pub(super) const LOOPBACK: [u8; 4] = [127, 0, 0, 1];

/// `OP_EXPOSE(port, tcp)` to ingressd; returns `(status, reason)`.
fn expose(ing: &KernelClient, nonce: u32, port: u16) -> Result<(u8, u8), ()> {
    let mut req = [0u8; 11];
    req[0] = IG_MAGIC0;
    req[1] = IG_MAGIC1;
    req[2] = IG_VERSION;
    req[3] = OP_EXPOSE;
    req[4..8].copy_from_slice(&nonce.to_le_bytes());
    req[8..10].copy_from_slice(&port.to_le_bytes());
    req[10] = PROTO_TCP;
    let (ing_send, _) = ing.slots();
    let mut out = [0u8; 32];
    nexus_ipc::exchange::call_matching(ing_send, REPLY, &req, &mut out, |rsp| {
        (rsp.len() >= 10
            && rsp[0] == IG_MAGIC0
            && rsp[1] == IG_MAGIC1
            && rsp[3] == OP_EXPOSE
            && u32::from_le_bytes([rsp[4], rsp[5], rsp[6], rsp[7]]) == nonce)
            .then_some((rsp[8], rsp[9]))
    })
    .map_err(|_| ())
}

/// A loopback backend listener.
fn listen(net: &mut Net, port: u16) -> Result<Listener, ()> {
    let at = WireAddr { ip: LOOPBACK, port };
    net.session.tcp_listen(at, 4, TcpOptions::default()).map_err(|_| ())
}

/// The next established connection of `l`, waiting for `ACCEPTED`.
pub(super) fn accept(net: &mut Net, l: &Listener) -> Result<Tcp, ()> {
    let h = l.handle();
    // An `ACCEPTED` raised before the level is read is stale; one raised after it is kept.
    net.session.discard(|e| e.sock == h && e.kind == event::ACCEPTED);
    if let Some((s, _peer)) = net.session.tcp_accept(l).map_err(|_| ())? {
        return Ok(s);
    }
    net.wait_sock(h, &[event::ACCEPTED]).ok_or(())?;
    match net.session.tcp_accept(l).map_err(|_| ())? {
        Some((s, _peer)) => Ok(s),
        None => Err(()),
    }
}

/// Bytes cross the gateway both ways.
fn allow_proof(
    net: &mut Net,
    ing: &KernelClient,
    ip: [u8; 4],
    backend: &Listener,
) -> Result<(), ()> {
    if expose(ing, 0x5201, ALLOW_PORT)? != (IG_STATUS_ALLOW, 0) {
        return Err(());
    }
    let mut client = net.connect(WireAddr { ip, port: ALLOW_PORT }).ok_or(())?;
    let crossed = (|| {
        if !net.write_all(&mut client, b"ping") {
            return Err(());
        }
        let mut server = accept(net, backend)?;
        let mut buf = [0u8; 4];
        let there = net.read_exact(&mut server, &mut buf) == Some(true) && &buf == b"ping";
        let back = there && net.write_all(&mut server, b"pong");
        net.close(server);
        let mut got = [0u8; 4];
        if back && net.read_exact(&mut client, &mut got) == Some(true) && &got == b"pong" {
            Ok(())
        } else {
            Err(())
        }
    })();
    net.close(client);
    crossed
}

/// The gateway accepts, judges the peer, and closes: end-of-stream.
fn closed_by_gateway(net: &mut Net, mut stream: Tcp) -> bool {
    let closed = net.closed_by_peer(&mut stream);
    net.close(stream);
    closed
}

fn cidr_proof(net: &mut Net, ing: &KernelClient, ip: [u8; 4]) -> Result<(), ()> {
    if expose(ing, 0x5202, CIDR_PORT)? != (IG_STATUS_ALLOW, 0) {
        return Err(());
    }
    let client = net.connect(WireAddr { ip, port: CIDR_PORT }).ok_or(())?;
    if closed_by_gateway(net, client) {
        Ok(())
    } else {
        Err(())
    }
}

fn rate_proof(net: &mut Net, ing: &KernelClient, ip: [u8; 4]) -> Result<(), ()> {
    if expose(ing, 0x5203, RATE_PORT)? != (IG_STATUS_ALLOW, 0) {
        return Err(());
    }
    // burst = 2: the first two are admitted (and forwarded to the backend listener, which
    // never needs to accept them), the third is refused.
    let to = WireAddr { ip, port: RATE_PORT };
    let first = net.connect(to).ok_or(())?;
    let second = net.connect(to);
    let third = net.connect(to);
    let refused = match third {
        Some(third) => closed_by_gateway(net, third),
        None => false,
    };
    net.close(first);
    if let Some(second) = second {
        net.close(second);
    }
    if refused {
        Ok(())
    } else {
        Err(())
    }
}

/// Runs the Layer-B proofs (single-VM; `local_ip` = the interface address).
pub(crate) fn ingress_gateway_proofs(net: &mut Net, local_ip: Option<[u8; 4]>) {
    let ip = local_ip.unwrap_or([10, 0, 2, 15]);
    let Ok(ing) = KernelClient::new_for("ingressd") else {
        emit_line(crate::markers::M_SELFTEST_INGRESS_ALLOW_FAIL);
        emit_line(crate::markers::M_SELFTEST_INGRESS_INTENT_DENY_FAIL);
        emit_line(crate::markers::M_SELFTEST_INGRESS_CIDR_DENY_FAIL);
        emit_line(crate::markers::M_SELFTEST_INGRESS_RATE_FAIL);
        return;
    };
    // Loopback backends first so every forwarded connection finds one.
    let backend_allow = listen(net, ALLOW_BACKEND);
    let backend_cidr = listen(net, CIDR_BACKEND);
    let backend_rate = listen(net, RATE_BACKEND);

    match backend_allow.as_ref().map_err(|_| ()).and_then(|b| allow_proof(net, &ing, ip, b)) {
        Ok(()) => emit_line(crate::markers::M_SELFTEST_INGRESS_ALLOW_OK),
        Err(()) => emit_line(crate::markers::M_SELFTEST_INGRESS_ALLOW_FAIL),
    }
    match expose(&ing, 0x5204, UNDECLARED_PORT) {
        Ok((IG_STATUS_DENY, REASON_POLICY)) => {
            emit_line(crate::markers::M_SELFTEST_INGRESS_INTENT_DENY_OK)
        }
        _ => emit_line(crate::markers::M_SELFTEST_INGRESS_INTENT_DENY_FAIL),
    }
    match cidr_proof(net, &ing, ip) {
        Ok(()) => emit_line(crate::markers::M_SELFTEST_INGRESS_CIDR_DENY_OK),
        Err(()) => emit_line(crate::markers::M_SELFTEST_INGRESS_CIDR_DENY_FAIL),
    }
    match rate_proof(net, &ing, ip) {
        Ok(()) => emit_line(crate::markers::M_SELFTEST_INGRESS_RATE_OK),
        Err(()) => emit_line(crate::markers::M_SELFTEST_INGRESS_RATE_FAIL),
    }
    for backend in [backend_allow, backend_cidr, backend_rate].into_iter().flatten() {
        let _ = net.session.close(backend.handle());
    }
}
