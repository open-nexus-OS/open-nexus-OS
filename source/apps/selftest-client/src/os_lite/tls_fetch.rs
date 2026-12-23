// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The TLS fetch proofs (ADR-0112, RFC-0129, TASK-0194 P2). The harness holds a route
//! to fetchd and `net.fetch`; it asks for one GET per leaf key type of the lab (`nx lab tls`:
//! ECDSA, Ed25519, RSA) and for four that must be refused, each by its own label — a chain to
//! another root, another name's certificate, an expired leaf, a key that is not the host's pin.
//! The lab's hosts are synthetic names with the address beside them: QEMU's user-net gateway on
//! a lane, the desk host's address (a build-time value, never printed) on a board. A board
//! image built without that value says `skipped`, neither ok nor FAIL.
//! Every exchange is waited: fetchd answers an accepted request within its own deadline.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU marker ladder (`SELFTEST: tls fetch … ok`, `SELFTEST: tls reject … ok`
//!   on the dhcp lane, judged against the lab server's own count)
//! ADR: docs/adr/0112-fetchd-owns-outbound-https-for-callers-without-a-connection-of-their-own.md

use super::alloc::vec;

use fetchd::wire::{encode_get, reason, status, Reply};
use nexus_net::wire::WireAddr;

use crate::markers::{self as m, emit_line};

/// The lane's lab server: user-mode networking maps the gateway to the host's loopback.
const LAB_ON_QEMU: WireAddr = WireAddr { ip: [10, 0, 2, 2], port: 8443 };
/// What every lab host answers a GET with.
const BODY: &[u8] = b"lab tls ok\n";

/// `(url, ok, FAIL)`: one fetch per leaf key type.
const FETCHES: [(&str, &str, &str); 3] = [
    ("https://ec.lab.test/", m::M_SELFTEST_TLS_FETCH_ECDSA_OK, m::M_SELFTEST_TLS_FETCH_ECDSA_FAIL),
    (
        "https://ed.lab.test/",
        m::M_SELFTEST_TLS_FETCH_ED25519_OK,
        m::M_SELFTEST_TLS_FETCH_ED25519_FAIL,
    ),
    ("https://rsa.lab.test/", m::M_SELFTEST_TLS_FETCH_RSA_OK, m::M_SELFTEST_TLS_FETCH_RSA_FAIL),
];

/// `(url, the refusal's reason, ok, FAIL)`: certificates the device must refuse.
const REJECTS: [(&str, u8, &str, &str); 4] = [
    (
        "https://rogue.lab.test/",
        reason::BAD_CHAIN,
        m::M_SELFTEST_TLS_REJECT_BAD_CHAIN_OK,
        m::M_SELFTEST_TLS_REJECT_BAD_CHAIN_FAIL,
    ),
    (
        "https://name.lab.test/",
        reason::NAME_MISMATCH,
        m::M_SELFTEST_TLS_REJECT_NAME_MISMATCH_OK,
        m::M_SELFTEST_TLS_REJECT_NAME_MISMATCH_FAIL,
    ),
    (
        "https://expired.lab.test/",
        reason::EXPIRED,
        m::M_SELFTEST_TLS_REJECT_EXPIRED_OK,
        m::M_SELFTEST_TLS_REJECT_EXPIRED_FAIL,
    ),
    (
        "https://pin.lab.test/",
        reason::UNPINNED,
        m::M_SELFTEST_TLS_REJECT_UNPINNED_OK,
        m::M_SELFTEST_TLS_REJECT_UNPINNED_FAIL,
    ),
];

/// `a.b.c.d:port`, nothing else.
pub(crate) fn parse_endpoint(text: &str) -> Option<WireAddr> {
    let (host, port) = text.split_once(':')?;
    let mut ip = [0u8; 4];
    let mut octets = host.split('.');
    for octet in &mut ip {
        *octet = octets.next()?.parse().ok()?;
    }
    if octets.next().is_some() {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    (ip != [0; 4] && port != 0).then_some(WireAddr { ip, port })
}

/// Where the lab server is for this machine.
fn lab_endpoint(board: bool) -> Option<WireAddr> {
    if board {
        parse_endpoint(option_env!("NEXUS_LAB_TLS_ADDR")?)
    } else {
        Some(LAB_ON_QEMU)
    }
}

/// One `OP_GET` on the declared route; the reply rides the harness's CAP_MOVE inbox.
fn get(nonce: u32, via: WireAddr, url: &str) -> Option<Reply> {
    let route = nexus_service_topology::slots::selftest_client::FETCHD;
    let reply = nexus_service_topology::slots::selftest_client::REPLY;
    let frame = encode_get(nonce, Some(via), url)?;
    let mut buf = vec![0u8; nexus_abi::IPC_PAYLOAD_MAX];
    let n = nexus_ipc::exchange::call_matching(route.send, reply, &frame, &mut buf, |rsp| {
        Reply::decode(rsp).filter(|r| r.nonce == nonce).map(|_| rsp.len())
    })
    .ok()?;
    Reply::decode(&buf[..n])
}

/// Every proof's FAIL, by name (no session with the stack: nothing can be fetched).
pub(crate) fn fail_all() {
    for (_, _, fail) in FETCHES {
        emit_line(fail);
    }
    for (_, _, _, fail) in REJECTS {
        emit_line(fail);
    }
}

/// The three fetches, then the four refusals.
pub(crate) fn tls_proofs(board: bool) {
    let Some(via) = lab_endpoint(board) else {
        emit_line(m::M_SELFTEST_TLS_FETCH_SKIPPED_NO_LAB_ENDPOINT);
        return;
    };
    let mut nonce = 0x7F5E_0000u32;
    for (url, ok, fail) in FETCHES {
        nonce += 1;
        let fetched = get(nonce, via, url).is_some_and(|r| {
            r.status == status::OK && r.http_status == 200 && r.inline.as_slice() == BODY
        });
        emit_line(if fetched { ok } else { fail });
    }
    for (url, why, ok, fail) in REJECTS {
        nonce += 1;
        let refused =
            get(nonce, via, url).is_some_and(|r| r.status == status::REFUSED && r.reason == why);
        emit_line(if refused { ok } else { fail });
    }
}
