// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `SELFTEST: net udp dns ok` — a proof that left the stack (TASK-0375 P3): a client
//! UDP socket (socket contract v2, RFC-0105 §2: bound to `0.0.0.0:0`, the stack picks the port,
//! no bind is asked) sends one DNS query record to the name server `IF_INFO` names (the seam's
//! `net.connect` decision at its first use) and an answer record comes back from that server
//! with the query's id and the response bit — the only remote the socket hears from. Every step
//! is the stack's answer or a socket event beside the harness's FAIL witness. A refused query,
//! no name server, no answer: `SELFTEST: net udp dns FAIL` — never an `ok` without the answer.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU markers `SELFTEST: net udp dns ok|FAIL`.

use nexus_net::layout::event;
use nexus_net::wire::{IfInfo, WireAddr, LOG2_MIN};

use super::Net;

/// The query's id (the answer must carry it).
const QUERY_ID: u16 = 0x4E58;

/// A standard query for `localhost` A, recursion desired — the name the QEMU user network's
/// resolver answers itself, so the proof never depends on the host's network (the address
/// matrix's rule: protocol-semantic, deterministic).
fn query() -> [u8; 27] {
    let mut q = [0u8; 27];
    q[0..2].copy_from_slice(&QUERY_ID.to_be_bytes());
    q[2] = 0x01; // RD
    q[5] = 1; // QDCOUNT = 1
    let name = b"\x09localhost\x00";
    q[12..12 + name.len()].copy_from_slice(name);
    let at = 12 + name.len();
    q[at..at + 4].copy_from_slice(&[0, 1, 0, 1]); // QTYPE A, QCLASS IN
    q
}

/// `Ok(())` after an answer to the query came back from the name server.
pub(crate) fn udp_dns_probe(net: &mut Net, info: Option<&IfInfo>) -> Result<(), ()> {
    let info = info.ok_or(())?;
    // The interface is up (an address applied) before anything is asked of the name server.
    info.configured().ok_or(())?;
    let server = WireAddr { ip: info.dns_server().ok_or(())?, port: 53 };
    // A client socket: the stack picks its port, no `net.bind`; it hears only from the server.
    let at = WireAddr { ip: [0; 4], port: 0 };
    let mut sock = net.session.udp_bind(at, LOG2_MIN, LOG2_MIN).map_err(|_| ())?;
    let h = sock.handle();
    let answered = (|| {
        net.session.send_to(&mut sock, server, &query()).map_err(|_| ())?;
        let mut buf = [0u8; 512];
        // Datagrams from anyone else are read and skipped; the witness bounds the whole wait.
        loop {
            net.session.discard(|e| e.sock == h && e.kind == event::READABLE);
            match net.session.recv_from(&mut sock, &mut buf).map_err(|_| ())? {
                Some(d) if d.from == server && d.len >= 12 => {
                    let id = u16::from_be_bytes([buf[0], buf[1]]);
                    if id == QUERY_ID && buf[2] & 0x80 != 0 {
                        return Ok(());
                    }
                }
                Some(_) => {}
                None => {
                    net.wait_sock(h, &[event::READABLE]).ok_or(())?;
                }
            }
        }
    })();
    let _ = net.session.close(h);
    answered
}
