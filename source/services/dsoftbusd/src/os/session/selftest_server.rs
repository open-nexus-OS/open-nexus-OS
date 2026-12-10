// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Selftest server loop runner for single-VM os_entry path — exercises Noise-XK handshake, QUIC frame exchange, and mux contract self-tests. Every frame is waited for as the UDP socket's `READABLE` edge; a failure or the end HOLDS in the kernel (no `yield_()` loop).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: No tests
//! ADR: docs/adr/0005-dsoftbus-architecture.md
//! Selftest server loop runner for single-VM os_entry path.

use super::quic_frame::{
    decode_quic_frame, encode_quic_frame, QUIC_OP_MSG1, QUIC_OP_MSG2, QUIC_OP_MSG3, QUIC_OP_PING,
    QUIC_OP_PONG,
};
use crate::os::entry::{hold_forever, park_forever};
use crate::os::netstack::udp_io::{udp_bind, udp_recv, udp_send_to};
use crate::os::netstack::{Session, Udp};
use nexus_noise_xk::{StaticKeypair, Transport, XkResponder, MSG1_LEN, MSG2_LEN, MSG3_LEN};

fn run_mux_contract_selftest() -> bool {
    use crate::os::mux_v2::{
        MuxHostEndpoint, MuxSessionState, PriorityClass, SendBudgetOutcome, StreamId, StreamName,
        WindowCredit, DEFAULT_INITIAL_STREAM_CREDIT, MAX_FRAME_PAYLOAD_BYTES,
    };

    let control_id = match StreamId::new(1) {
        Some(v) => v,
        None => return false,
    };
    let bulk_id = match StreamId::new(2) {
        Some(v) => v,
        None => return false,
    };
    let control_pri = match PriorityClass::new(PriorityClass::HIGHEST) {
        Some(v) => v,
        None => return false,
    };
    let bulk_pri = match PriorityClass::new(4) {
        Some(v) => v,
        None => return false,
    };
    let control_name = match StreamName::new("selftest/control") {
        Ok(v) => v,
        Err(_) => return false,
    };
    let bulk_name = match StreamName::new("selftest/bulk") {
        Ok(v) => v,
        Err(_) => return false,
    };
    let credit = WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT);

    // Endpoint-level proof: OPEN/OPEN_ACK + DATA propagation with typed names.
    let mut client = MuxHostEndpoint::new_authenticated(0);
    let mut server = MuxHostEndpoint::new_authenticated(0);
    if client.open_stream(control_id, control_pri, control_name.clone(), credit).is_err() {
        return false;
    }
    if client.open_stream(bulk_id, bulk_pri, bulk_name.clone(), credit).is_err() {
        return false;
    }
    let client_open_events = client.drain_outbound();
    for event in client_open_events {
        if server.ingest(event).is_err() {
            return false;
        }
    }
    let mut saw_control_accept = false;
    let mut saw_bulk_accept = false;
    while let Some(accepted) = server.accept_stream() {
        if accepted.stream_id == control_id && accepted.name.as_str() == "selftest/control" {
            saw_control_accept = true;
        }
        if accepted.stream_id == bulk_id && accepted.name.as_str() == "selftest/bulk" {
            saw_bulk_accept = true;
        }
    }
    if !(saw_control_accept && saw_bulk_accept) {
        return false;
    }
    let server_open_ack_events = server.drain_outbound();
    for event in server_open_ack_events {
        if client.ingest(event).is_err() {
            return false;
        }
    }

    let control_sent =
        matches!(client.send_data(control_id, control_pri, 16), Ok(SendBudgetOutcome::Sent { .. }));
    let bulk_sent =
        matches!(client.send_data(bulk_id, bulk_pri, 128), Ok(SendBudgetOutcome::Sent { .. }));
    if !(control_sent && bulk_sent) {
        return false;
    }
    let client_data_events = client.drain_outbound();
    for event in client_data_events {
        if server.ingest(event).is_err() {
            return false;
        }
    }
    let control_buffered = server.buffered_bytes(control_id).unwrap_or(0) >= 16;
    let bulk_buffered = server.buffered_bytes(bulk_id).unwrap_or(0) >= 128;
    if !(control_buffered && bulk_buffered) {
        return false;
    }

    // Session-level proof: scheduler prioritizes control, and credit exhaustion backpressures bulk.
    let mut priority_session = MuxSessionState::new_authenticated(0);
    if priority_session
        .open_stream(control_id, control_pri, WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT))
        .is_err()
    {
        return false;
    }
    if priority_session
        .open_stream(bulk_id, bulk_pri, WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT))
        .is_err()
    {
        return false;
    }
    if priority_session.send_data(bulk_id, 8).is_err() {
        return false;
    }
    if priority_session.send_data(control_id, 8).is_err() {
        return false;
    }
    let control_priority_wins =
        matches!(priority_session.dequeue_next_stream(), Some(id) if id == control_id);
    if !control_priority_wins {
        return false;
    }

    let mut backpressure_session = MuxSessionState::new_authenticated(0);
    if backpressure_session
        .open_stream(bulk_id, bulk_pri, WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT))
        .is_err()
    {
        return false;
    }
    let first = backpressure_session.send_data(bulk_id, MAX_FRAME_PAYLOAD_BYTES);
    let second = backpressure_session.send_data(bulk_id, MAX_FRAME_PAYLOAD_BYTES);
    let third = backpressure_session.send_data(bulk_id, 1);
    let backpressure_ok = matches!(first, Ok(SendBudgetOutcome::Sent { .. }))
        && matches!(second, Ok(SendBudgetOutcome::Sent { .. }))
        && matches!(third, Ok(SendBudgetOutcome::WouldBlock { .. }));

    backpressure_ok
}

/// The next QUIC frame on `udp` that `accept` takes — `(from, op, nonce, payload length)`; a
/// frame it refuses is dropped and the next one waited for. Parks on the socket's `READABLE`.
fn recv_frame(
    net: &mut Session,
    udp: &mut Udp,
    in_frame: &mut [u8; 256],
    payload_out: &mut [u8],
    mut accept: impl FnMut(([u8; 4], u16), u8, u32, &[u8]) -> bool,
) -> core::result::Result<(([u8; 4], u16), u32, usize), ()> {
    loop {
        let (from_ip, from_port, n) = udp_recv(net, udp, in_frame)?;
        let Some((op, nonce, payload)) = decode_quic_frame(in_frame, n) else {
            continue;
        };
        if !accept((from_ip, from_port), op, nonce, payload) || payload.len() > payload_out.len() {
            continue;
        }
        payload_out[..payload.len()].copy_from_slice(payload);
        return Ok(((from_ip, from_port), nonce, payload.len()));
    }
}

fn run_quic_udp_selftest_server_loop(net: &mut Session, port: u16) -> ! {
    let Ok(mut udp) = udp_bind(net, [0, 0, 0, 0], port) else {
        hold_forever("dsoftbusd: quic udp bind FAIL");
    };

    let server_static =
        StaticKeypair::from_secret(crate::os::entry::derive_test_secret(0xA0, port));
    let server_eph_seed = crate::os::entry::derive_test_secret(0xC0, port);
    let client_static_expected =
        StaticKeypair::from_secret(crate::os::entry::derive_test_secret(0xB0, port)).public;
    let mut responder = XkResponder::new(server_static, client_static_expected, server_eph_seed);

    let mut in_frame = [0u8; 256];
    let mut out_frame = [0u8; 256];

    // msg1 from any peer: it names the peer and the session nonce.
    let mut msg1 = [0u8; MSG1_LEN];
    let Ok((peer, session_nonce, _)) =
        recv_frame(net, &mut udp, &mut in_frame, &mut msg1, |_, op, _, payload| {
            op == QUIC_OP_MSG1 && payload.len() == MSG1_LEN
        })
    else {
        hold_forever("dsoftbusd: quic msg1 timeout");
    };
    let (peer_ip, peer_port) = peer;
    let mut msg2 = [0u8; MSG2_LEN];
    if responder.read_msg1_write_msg2(&msg1, &mut msg2).is_err() {
        hold_forever("dsoftbusd: quic msg2 gen FAIL");
    }
    let Some(msg2_len) = encode_quic_frame(QUIC_OP_MSG2, session_nonce, &msg2, &mut out_frame)
    else {
        hold_forever("dsoftbusd: quic msg2 frame FAIL");
    };
    if udp_send_to(net, &mut udp, peer_ip, peer_port, &out_frame[..msg2_len]).is_err() {
        hold_forever("dsoftbusd: quic msg2 send FAIL");
    }

    // msg3 and PING: only the peer of msg1, only this session's nonce.
    let mut msg3 = [0u8; MSG3_LEN];
    if recv_frame(net, &mut udp, &mut in_frame, &mut msg3, |from, op, nonce, payload| {
        from == peer && nonce == session_nonce && op == QUIC_OP_MSG3 && payload.len() == MSG3_LEN
    })
    .is_err()
    {
        hold_forever("dsoftbusd: quic msg3 timeout");
    }

    let transport_keys = match responder.read_msg3_finish(&msg3) {
        Ok(keys) => keys,
        Err(nexus_noise_xk::NoiseError::StaticKeyMismatch) => {
            hold_forever("dsoftbusd: noise static key mismatch");
        }
        Err(_) => {
            hold_forever("dsoftbusd: quic msg3 FAIL");
        }
    };
    let mut _transport = Transport::new(transport_keys);
    let _ = nexus_abi::trace_line("dsoftbusd: auth ok");

    let mut ping = [0u8; 4];
    if recv_frame(net, &mut udp, &mut in_frame, &mut ping, |from, op, nonce, payload| {
        from == peer && nonce == session_nonce && op == QUIC_OP_PING && payload == b"PING"
    })
    .is_err()
    {
        hold_forever("dsoftbusd: quic ping timeout");
    }

    let Some(pong_len) = encode_quic_frame(QUIC_OP_PONG, session_nonce, b"PONG", &mut out_frame)
    else {
        hold_forever("dsoftbusd: quic pong frame FAIL");
    };
    if udp_send_to(net, &mut udp, peer_ip, peer_port, &out_frame[..pong_len]).is_err() {
        hold_forever("dsoftbusd: quic pong send FAIL");
    }

    let _ = nexus_abi::trace_line("dsoftbusd: os session ok");
    let _ = nexus_abi::debug_println("SELFTEST: quic session ok");

    if run_mux_contract_selftest() {
        let _ = nexus_abi::debug_println("dsoftbus:mux session up");
        let _ = nexus_abi::debug_println("dsoftbus:mux data ok");
        let _ = nexus_abi::debug_println("SELFTEST: mux pri control ok");
        let _ = nexus_abi::debug_println("SELFTEST: mux bulk ok");
        let _ = nexus_abi::debug_println("SELFTEST: mux backpressure ok");
    } else {
        let _ = nexus_abi::debug_println("dsoftbus:mux selftest fail");
    }

    // The selftest session is done: the daemon parks in the kernel (zero CPU, no line).
    park_forever()
}

pub(crate) fn run_selftest_server_loop(
    net: &mut Session,
    port: u16,
    transport_selection: crate::os::entry::OsTransportSelection,
) -> ! {
    match transport_selection {
        crate::os::entry::OsTransportSelection::QuicUdp => {
            run_quic_udp_selftest_server_loop(net, port)
        }
    }
}
