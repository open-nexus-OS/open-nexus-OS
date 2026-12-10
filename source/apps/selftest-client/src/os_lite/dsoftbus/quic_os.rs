// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: DSoftBus OS QUIC-v2 transport probe used by the selftest-client to
//! drive the deterministic Noise XK + QUIC datagram session against
//! `dsoftbusd`, over socket contract v2 (RFC-0105 §2; TASK-0370 P1): a client UDP socket
//! (port 0 — the stack picks the port, no `net.bind`), datagrams through the record rings, every
//! wait parked on the socket's `READABLE` beside the net session's FAIL witness — never a poll.
//! The QUIC frames and the Noise XK handshake are unchanged.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU marker ladder via `just test-os` (REQUIRE_DSOFTBUS=1).
//!   Required markers (emitted by callers / dsoftbusd, not this probe):
//!     - dsoftbusd: transport selected quic
//!     - dsoftbusd: auth ok
//!     - dsoftbusd: os session ok
//!     - SELFTEST: quic session ok
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md, docs/rfcs/RFC-0038-*.md

use nexus_net::layout::event;
use nexus_net::wire::{WireAddr, LOG2_MIN};

use super::super::net::Net;

pub(crate) fn dsoftbus_os_transport_probe() -> core::result::Result<(), ()> {
    const QUIC_FRAME_MAGIC0: u8 = b'Q';
    const QUIC_FRAME_MAGIC1: u8 = b'D';
    const QUIC_FRAME_VERSION: u8 = 1;
    const QUIC_FRAME_HEADER_LEN: usize = 10;
    const QUIC_OP_MSG1: u8 = 1;
    const QUIC_OP_MSG2: u8 = 2;
    const QUIC_OP_MSG3: u8 = 3;
    const QUIC_OP_PING: u8 = 4;
    const QUIC_OP_PONG: u8 = 5;
    const SESSION_NONCE: u32 = 0x5155_4943;

    fn encode_quic_frame(
        op: u8,
        session_nonce: u32,
        payload: &[u8],
        out: &mut [u8; 256],
    ) -> Option<usize> {
        if payload.len() > out.len().saturating_sub(QUIC_FRAME_HEADER_LEN) {
            return None;
        }
        out[0] = QUIC_FRAME_MAGIC0;
        out[1] = QUIC_FRAME_MAGIC1;
        out[2] = QUIC_FRAME_VERSION;
        out[3] = op;
        out[4..8].copy_from_slice(&session_nonce.to_le_bytes());
        out[8..10].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        out[10..10 + payload.len()].copy_from_slice(payload);
        Some(QUIC_FRAME_HEADER_LEN + payload.len())
    }

    fn decode_quic_frame(buf: &[u8], n: usize) -> Option<(u8, u32, &[u8])> {
        if n < QUIC_FRAME_HEADER_LEN {
            return None;
        }
        if buf[0] != QUIC_FRAME_MAGIC0
            || buf[1] != QUIC_FRAME_MAGIC1
            || buf[2] != QUIC_FRAME_VERSION
        {
            return None;
        }
        let op = buf[3];
        let session_nonce = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let payload_len = u16::from_le_bytes([buf[8], buf[9]]) as usize;
        let payload_end = QUIC_FRAME_HEADER_LEN.checked_add(payload_len)?;
        if payload_end > n || payload_end > buf.len() {
            return None;
        }
        Some((op, session_nonce, &buf[QUIC_FRAME_HEADER_LEN..payload_end]))
    }

    let mut net = Net::open().ok_or(())?;
    let result = run(&mut net);
    net.finish();
    return result;

    fn run(net: &mut Net) -> core::result::Result<(), ()> {
        // QUIC-v2 over UDP datagrams against dsoftbusd session endpoint.
        let port: u16 = 34_567;
        let server_ip = [10, 0, 2, 15];
        let server = WireAddr { ip: server_ip, port };
        // A client socket: the stack picks its port and admits `server` at its first datagram.
        let at = WireAddr { ip: [0; 4], port: 0 };
        let mut udp = net.session.udp_bind(at, LOG2_MIN, LOG2_MIN).map_err(|_| ())?;
        let h = udp.handle();

        // ============================================================
        // REAL Noise XK Handshake (RFC-0008) - Initiator side
        // ============================================================
        use nexus_noise_xk::{StaticKeypair, Transport, XkInitiator, MSG1_LEN, MSG2_LEN, MSG3_LEN};

        // SECURITY: bring-up test keys, NOT production custody
        // These keys are deterministic and derived from port for reproducibility only.
        // Phase 2 integrates with keystored for real key provisioning.
        fn derive_test_secret(tag: u8, port: u16) -> [u8; 32] {
            let mut seed = [0u8; 32];
            seed[0] = tag;
            seed[1] = (port >> 8) as u8;
            seed[2] = (port & 0xff) as u8;
            // Fill rest with deterministic pattern
            for i in 3..32 {
                seed[i] = ((tag as u16).wrapping_mul(port).wrapping_add(i as u16) & 0xff) as u8;
            }
            seed
        }

        // Client (initiator) static keypair - derived from port with tag 0xB0
        // SECURITY: bring-up test keys, NOT production custody
        let client_static = StaticKeypair::from_secret(derive_test_secret(0xB0, port));
        // Client ephemeral seed - derived from port with tag 0xD0
        // SECURITY: bring-up test keys, NOT production custody
        let client_eph_seed = derive_test_secret(0xD0, port);
        // Expected server static public key (server uses tag 0xA0)
        // SECURITY: bring-up test keys, NOT production custody
        let server_static_expected =
            StaticKeypair::from_secret(derive_test_secret(0xA0, port)).public;

        let mut initiator =
            XkInitiator::new(client_static, server_static_expected, client_eph_seed);

        /// The next datagram from `server` whose QUIC frame `want` accepts, parked on `READABLE`
        /// beside the session's FAIL witness (`None` = the witness fired or the session broke).
        fn recv_frame(
            net: &mut Net,
            udp: &mut nexus_net::client::Udp,
            server: WireAddr,
            inbound: &mut [u8],
            mut want: impl FnMut(u8, u32, &[u8]) -> bool,
        ) -> Option<usize> {
            let h = udp.handle();
            loop {
                net.session.discard(|e| e.sock == h && e.kind == event::READABLE);
                match net.session.recv_from(udp, inbound).ok()? {
                    Some(d) if d.from == server => {
                        if let Some((op, nonce, payload)) = decode_quic_frame(inbound, d.len) {
                            if want(op, nonce, payload) {
                                return Some(d.len);
                            }
                        }
                    }
                    Some(_) => {}
                    None => {
                        net.wait_sock(h, &[event::READABLE])?;
                    }
                }
            }
        }

        // Step 1: Write msg1 (initiator ephemeral public key, 32 bytes)
        let mut msg1 = [0u8; MSG1_LEN];
        initiator.write_msg1(&mut msg1);
        let mut frame = [0u8; 256];
        let msg1_len =
            encode_quic_frame(QUIC_OP_MSG1, SESSION_NONCE, &msg1, &mut frame).ok_or(())?;
        net.session.send_to(&mut udp, server, &frame[..msg1_len]).map_err(|_| ())?;

        // Step 2: Read msg2 (responder ephemeral + encrypted static + tag, 96 bytes)
        let mut msg2 = [0u8; MSG2_LEN];
        let mut inbound = [0u8; 256];
        let got_msg2 = recv_frame(net, &mut udp, server, &mut inbound, |op, nonce, payload| {
            let ok = op == QUIC_OP_MSG2 && nonce == SESSION_NONCE && payload.len() == MSG2_LEN;
            if ok {
                msg2.copy_from_slice(payload);
            }
            ok
        });
        if got_msg2.is_none() {
            let _ = net.session.close(h);
            return Err(());
        }

        // Step 3: Write msg3 and get transport keys (encrypted initiator static + tag, 64 bytes)
        let mut msg3 = [0u8; MSG3_LEN];
        let transport_keys = initiator.read_msg2_write_msg3(&msg2, &mut msg3).map_err(|_| ())?;
        let msg3_len =
            encode_quic_frame(QUIC_OP_MSG3, SESSION_NONCE, &msg3, &mut frame).ok_or(())?;
        net.session.send_to(&mut udp, server, &frame[..msg3_len]).map_err(|_| ())?;

        // Create transport for encrypted communication
        let mut _transport = Transport::new(transport_keys);

        // Handshake complete - server will emit crate::markers::M_DSOFTBUSD_AUTH_OK after processing msg3

        // WRITE "PING" datagram frame.
        let ping_len =
            encode_quic_frame(QUIC_OP_PING, SESSION_NONCE, b"PING", &mut frame).ok_or(())?;
        net.session.send_to(&mut udp, server, &frame[..ping_len]).map_err(|_| ())?;

        // READ "PONG" datagram frame.
        let pong = recv_frame(net, &mut udp, server, &mut inbound, |op, nonce, payload| {
            op == QUIC_OP_PONG && nonce == SESSION_NONCE && payload == b"PONG"
        });
        let _ = net.session.close(h);
        pong.map(|_| ()).ok_or(())
    }
}
