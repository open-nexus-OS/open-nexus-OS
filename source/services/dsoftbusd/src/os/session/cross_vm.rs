// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Cross-VM DSoftBus orchestration runner (discovery + session establishment). The
//! setup loop parks ONCE per pass on the session's events for exactly its sockets — a discovery
//! datagram (`READABLE` on the UDP socket), the dial's `CONNECTED|ERROR|CLOSED`, a connection on
//! the listener (`ACCEPTED`) — or the session's end. Announces are events too: at a round's
//! start, the responder's answer to its peer, the initiator's ask after a failed dial
//! (`steps::should_send_announce`), plus a declared re-announce deadline while unconnected
//! (`session::announce`, `Design`). The handshake and the mux ladder are byte-identical; their
//! reads and writes park on the stream's own edges.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Host session seam tests + QEMU 2-VM marker proof (`tools/os2vm.sh`)
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use alloc::string::String;
use alloc::vec::Vec;
use nexus_discovery_packet::{decode_announce_v1, encode_announce_v1, AnnounceV1};
use nexus_net::client::Woke;
use nexus_net::wire::status;
use nexus_peer_lru::{PeerEntry, PeerLru};

use crate::os::discovery::state::{get_peer_ip, set_peer_ip, DISC_PORT, MCAST_IP};
use crate::os::entry_pure::{OS2VM_NODE_A_IP, OS2VM_NODE_B_IP, QEMU_USERNET_FALLBACK_IP};
use crate::os::mux_v2::{
    MuxHostEndpoint, MuxSessionState, MuxWireEvent, PriorityClass, SendBudgetOutcome, StreamId,
    StreamName, StreamState, WindowCredit, DEFAULT_INITIAL_STREAM_CREDIT, MAX_FRAME_PAYLOAD_BYTES,
};
use crate::os::netstack::rules::{self, Dial, ACCEPT_ENDS, DIAL_ENDS, UDP_ENDS};
use crate::os::netstack::stream_io::{
    dial, dial_state, tcp_listen, try_accept, DIAL_PROTOCOL, DIAL_TRANSPORT,
};
use crate::os::netstack::udp_io::{forget_readable, udp_bind, udp_send_to, udp_try_recv};
use crate::os::netstack::{close, stream_read_exact, stream_write_all, Session, Tcp, Udp};
use crate::os::session::announce::Reannounce;
use crate::os::session::fsm::SessionFsm;
use crate::os::session::handshake::derive_test_secret;
use crate::os::session::records::{MAX_REQ, REQ_CIPH, REQ_PLAIN};
use crate::os::session::steps::{
    identity_binding_matches, on_handshake_failure, should_dial, should_send_announce,
    AnnounceCause,
};

const MUX_PROTO_MAGIC0: u8 = b'M';
const MUX_PROTO_MAGIC1: u8 = b'X';
const MUX_PROTO_VERSION: u8 = 1;
const MUX_BATCH_MAX_EVENTS: usize = 8;
const MUX_OP_OPEN_BATCH: u8 = 0x31;
const MUX_OP_OPEN_ACK_BATCH: u8 = 0x32;
const MUX_OP_DATA_BATCH: u8 = 0x33;
const MUX_OP_DATA_ECHO_BATCH: u8 = 0x34;
const MUX_OP_FINAL_SYNC: u8 = 0x35;
const MUX_OP_FINAL_ACK: u8 = 0x36;
const MUX_EVENT_OPEN: u8 = 1;
const MUX_EVENT_OPEN_ACK: u8 = 2;
const MUX_EVENT_DATA: u8 = 3;

fn encode_mux_wire_batch(events: &[MuxWireEvent]) -> core::result::Result<Vec<u8>, ()> {
    if events.len() > MUX_BATCH_MAX_EVENTS {
        return Err(());
    }
    let mut payload: Vec<u8> = Vec::with_capacity(64);
    payload.extend_from_slice(&[
        MUX_PROTO_MAGIC0,
        MUX_PROTO_MAGIC1,
        MUX_PROTO_VERSION,
        events.len() as u8,
    ]);
    for event in events {
        match event {
            MuxWireEvent::Open { stream_id, priority, name } => {
                let name_bytes = name.as_str().as_bytes();
                if name_bytes.len() > u8::MAX as usize {
                    return Err(());
                }
                payload.push(MUX_EVENT_OPEN);
                payload.extend_from_slice(&stream_id.get().to_le_bytes());
                payload.push(priority.get());
                payload.push(name_bytes.len() as u8);
                payload.extend_from_slice(name_bytes);
            }
            MuxWireEvent::OpenAck { stream_id, priority } => {
                payload.push(MUX_EVENT_OPEN_ACK);
                payload.extend_from_slice(&stream_id.get().to_le_bytes());
                payload.push(priority.get());
            }
            MuxWireEvent::Data { stream_id, priority, payload_len } => {
                if *payload_len > u16::MAX as usize {
                    return Err(());
                }
                payload.push(MUX_EVENT_DATA);
                payload.extend_from_slice(&stream_id.get().to_le_bytes());
                payload.push(priority.get());
                payload.extend_from_slice(&(*payload_len as u16).to_le_bytes());
            }
            _ => return Err(()),
        }
        if payload.len() > MAX_REQ {
            return Err(());
        }
    }
    Ok(payload)
}

fn decode_mux_wire_batch(payload: &[u8]) -> core::result::Result<Vec<MuxWireEvent>, ()> {
    if payload.len() < 4 {
        return Err(());
    }
    if payload[0] != MUX_PROTO_MAGIC0
        || payload[1] != MUX_PROTO_MAGIC1
        || payload[2] != MUX_PROTO_VERSION
    {
        return Err(());
    }
    let event_count = payload[3] as usize;
    if event_count > MUX_BATCH_MAX_EVENTS {
        return Err(());
    }
    let mut cursor = 4usize;
    let mut events: Vec<MuxWireEvent> = Vec::with_capacity(event_count);
    for _ in 0..event_count {
        if cursor + 6 > payload.len() {
            return Err(());
        }
        let kind = payload[cursor];
        cursor += 1;
        let stream_id = StreamId::new(u32::from_le_bytes([
            payload[cursor],
            payload[cursor + 1],
            payload[cursor + 2],
            payload[cursor + 3],
        ]))
        .ok_or(())?;
        cursor += 4;
        let priority = PriorityClass::new(payload[cursor]).ok_or(())?;
        cursor += 1;
        let event = match kind {
            MUX_EVENT_OPEN => {
                if cursor >= payload.len() {
                    return Err(());
                }
                let name_len = payload[cursor] as usize;
                cursor += 1;
                if cursor + name_len > payload.len() {
                    return Err(());
                }
                let name_bytes = &payload[cursor..cursor + name_len];
                cursor += name_len;
                let name_utf8 = core::str::from_utf8(name_bytes).map_err(|_| ())?;
                let name = StreamName::new(String::from(name_utf8)).map_err(|_| ())?;
                MuxWireEvent::Open { stream_id, priority, name }
            }
            MUX_EVENT_OPEN_ACK => MuxWireEvent::OpenAck { stream_id, priority },
            MUX_EVENT_DATA => {
                if cursor + 2 > payload.len() {
                    return Err(());
                }
                let payload_len =
                    u16::from_le_bytes([payload[cursor], payload[cursor + 1]]) as usize;
                cursor += 2;
                MuxWireEvent::Data { stream_id, priority, payload_len }
            }
            _ => return Err(()),
        };
        events.push(event);
    }
    if cursor != payload.len() {
        return Err(());
    }
    Ok(events)
}

fn send_mux_control_record(
    transport: &mut nexus_noise_xk::Transport,
    net: &mut Session,
    sock: &mut Tcp,
    opcode: u8,
    payload: &[u8],
) -> core::result::Result<(), ()> {
    if payload.len() > MAX_REQ {
        return Err(());
    }
    let mut plain = [0u8; REQ_PLAIN];
    plain[0] = opcode;
    plain[1..3].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    plain[3..3 + payload.len()].copy_from_slice(payload);
    let mut ciph = [0u8; REQ_CIPH];
    let encrypted = transport.encrypt(&plain, &mut ciph).map_err(|_| ())?;
    if encrypted != REQ_CIPH {
        return Err(());
    }
    stream_write_all(net, sock, &ciph)
}

fn recv_mux_control_record(
    transport: &mut nexus_noise_xk::Transport,
    net: &mut Session,
    sock: &mut Tcp,
) -> core::result::Result<(u8, Vec<u8>), ()> {
    let mut ciph = [0u8; REQ_CIPH];
    stream_read_exact(net, sock, &mut ciph)?;
    let mut plain = [0u8; REQ_PLAIN];
    let decrypted = transport.decrypt(&ciph, &mut plain).map_err(|_| ())?;
    if decrypted != REQ_PLAIN {
        return Err(());
    }
    let payload_len = u16::from_le_bytes([plain[1], plain[2]]) as usize;
    if payload_len > MAX_REQ {
        return Err(());
    }
    let mut payload = Vec::with_capacity(payload_len);
    payload.extend_from_slice(&plain[3..3 + payload_len]);
    Ok((plain[0], payload))
}

fn mux_priority_backpressure_local_ok(
    control_id: StreamId,
    bulk_id: StreamId,
    control_priority: PriorityClass,
    bulk_priority: PriorityClass,
) -> bool {
    let mut priority_session = MuxSessionState::new_authenticated(0);
    if priority_session
        .open_stream(control_id, control_priority, WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT))
        .is_err()
    {
        return false;
    }
    if priority_session
        .open_stream(bulk_id, bulk_priority, WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT))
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
    let control_wins =
        matches!(priority_session.dequeue_next_stream(), Some(id) if id == control_id);

    let mut backpressure_session = MuxSessionState::new_authenticated(0);
    if backpressure_session
        .open_stream(bulk_id, bulk_priority, WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT))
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

    control_wins && backpressure_ok
}

fn run_cross_vm_mux_ladder(
    is_initiator: bool,
    transport: &mut nexus_noise_xk::Transport,
    net: &mut Session,
    sock: &mut Tcp,
) -> core::result::Result<(), ()> {
    let control_id = StreamId::new(1).ok_or(())?;
    let bulk_id = StreamId::new(2).ok_or(())?;
    let control_priority = PriorityClass::new(PriorityClass::HIGHEST).ok_or(())?;
    let bulk_priority = PriorityClass::new(4).ok_or(())?;
    let control_name = StreamName::new("crossvm/control").map_err(|_| ())?;
    let bulk_name = StreamName::new("crossvm/bulk").map_err(|_| ())?;
    let credit = WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT);
    let mut endpoint = MuxHostEndpoint::new_authenticated(0);

    if is_initiator {
        endpoint
            .open_stream(control_id, control_priority, control_name.clone(), credit)
            .map_err(|_| ())?;
        endpoint.open_stream(bulk_id, bulk_priority, bulk_name.clone(), credit).map_err(|_| ())?;
        let open_payload = encode_mux_wire_batch(&endpoint.drain_outbound())?;
        send_mux_control_record(transport, net, sock, MUX_OP_OPEN_BATCH, &open_payload)?;
        let (open_ack_opcode, open_ack_payload) = recv_mux_control_record(transport, net, sock)?;
        if open_ack_opcode != MUX_OP_OPEN_ACK_BATCH {
            return Err(());
        }
        for event in decode_mux_wire_batch(&open_ack_payload)? {
            let _ = endpoint.ingest(event).map_err(|_| ())?;
        }
        if endpoint.stream_state(control_id) != Some(StreamState::Open)
            || endpoint.stream_state(bulk_id) != Some(StreamState::Open)
        {
            return Err(());
        }
        let _ = nexus_abi::debug_println("dsoftbus:mux crossvm session up");

        let control_data_ok = matches!(
            endpoint.send_data(control_id, control_priority, 32),
            Ok(SendBudgetOutcome::Sent { .. })
        );
        let bulk_data_ok = matches!(
            endpoint.send_data(bulk_id, bulk_priority, 96),
            Ok(SendBudgetOutcome::Sent { .. })
        );
        if !(control_data_ok && bulk_data_ok) {
            return Err(());
        }
        let data_payload = encode_mux_wire_batch(&endpoint.drain_outbound())?;
        send_mux_control_record(transport, net, sock, MUX_OP_DATA_BATCH, &data_payload)?;
        let (data_echo_opcode, data_echo_payload) = recv_mux_control_record(transport, net, sock)?;
        if data_echo_opcode != MUX_OP_DATA_ECHO_BATCH {
            return Err(());
        }
        for event in decode_mux_wire_batch(&data_echo_payload)? {
            let _ = endpoint.ingest(event).map_err(|_| ())?;
        }
        if endpoint.buffered_bytes(control_id).unwrap_or(0) < 24
            || endpoint.buffered_bytes(bulk_id).unwrap_or(0) < 64
        {
            return Err(());
        }
        let _ = nexus_abi::debug_println("dsoftbus:mux crossvm data ok");

        if !mux_priority_backpressure_local_ok(control_id, bulk_id, control_priority, bulk_priority)
        {
            return Err(());
        }
        let _ = nexus_abi::debug_println("SELFTEST: mux crossvm pri control ok");
        let _ = nexus_abi::debug_println("SELFTEST: mux crossvm bulk ok");
        let _ = nexus_abi::debug_println("SELFTEST: mux crossvm backpressure ok");

        send_mux_control_record(transport, net, sock, MUX_OP_FINAL_SYNC, &[])?;
        let (final_opcode, _) = recv_mux_control_record(transport, net, sock)?;
        if final_opcode != MUX_OP_FINAL_ACK {
            return Err(());
        }
        return Ok(());
    }

    let (open_opcode, open_payload) = recv_mux_control_record(transport, net, sock)?;
    if open_opcode != MUX_OP_OPEN_BATCH {
        return Err(());
    }
    for event in decode_mux_wire_batch(&open_payload)? {
        let _ = endpoint.ingest(event).map_err(|_| ())?;
    }
    let mut saw_control_accept = false;
    let mut saw_bulk_accept = false;
    while let Some(accepted) = endpoint.accept_stream() {
        if accepted.stream_id == control_id && accepted.name.as_str() == "crossvm/control" {
            saw_control_accept = true;
        }
        if accepted.stream_id == bulk_id && accepted.name.as_str() == "crossvm/bulk" {
            saw_bulk_accept = true;
        }
    }
    if !(saw_control_accept && saw_bulk_accept) {
        return Err(());
    }
    let open_ack_payload = encode_mux_wire_batch(&endpoint.drain_outbound())?;
    send_mux_control_record(transport, net, sock, MUX_OP_OPEN_ACK_BATCH, &open_ack_payload)?;
    let _ = nexus_abi::debug_println("dsoftbus:mux crossvm session up");

    let (data_opcode, data_payload) = recv_mux_control_record(transport, net, sock)?;
    if data_opcode != MUX_OP_DATA_BATCH {
        return Err(());
    }
    for event in decode_mux_wire_batch(&data_payload)? {
        let _ = endpoint.ingest(event).map_err(|_| ())?;
    }
    if endpoint.buffered_bytes(control_id).unwrap_or(0) < 32
        || endpoint.buffered_bytes(bulk_id).unwrap_or(0) < 96
    {
        return Err(());
    }
    let control_echo_ok = matches!(
        endpoint.send_data(control_id, control_priority, 24),
        Ok(SendBudgetOutcome::Sent { .. })
    );
    let bulk_echo_ok = matches!(
        endpoint.send_data(bulk_id, bulk_priority, 64),
        Ok(SendBudgetOutcome::Sent { .. })
    );
    if !(control_echo_ok && bulk_echo_ok) {
        return Err(());
    }
    let data_echo_payload = encode_mux_wire_batch(&endpoint.drain_outbound())?;
    send_mux_control_record(transport, net, sock, MUX_OP_DATA_ECHO_BATCH, &data_echo_payload)?;
    let _ = nexus_abi::debug_println("dsoftbus:mux crossvm data ok");

    if !mux_priority_backpressure_local_ok(control_id, bulk_id, control_priority, bulk_priority) {
        return Err(());
    }
    let _ = nexus_abi::debug_println("SELFTEST: mux crossvm pri control ok");
    let _ = nexus_abi::debug_println("SELFTEST: mux crossvm bulk ok");
    let _ = nexus_abi::debug_println("SELFTEST: mux crossvm backpressure ok");

    let (final_opcode, _) = recv_mux_control_record(transport, net, sock)?;
    if final_opcode != MUX_OP_FINAL_SYNC {
        return Err(());
    }
    send_mux_control_record(transport, net, sock, MUX_OP_FINAL_ACK, &[])
}

/// Diagnostic lines printed once per boot (one bit each).
#[derive(Default)]
struct Once(u64);

impl Once {
    fn line(&mut self, bit: u32, text: &str) {
        if self.0 & (1u64 << bit) == 0 {
            self.0 |= 1u64 << bit;
            let _ = nexus_abi::debug_println(text);
        }
    }

    fn trace(&mut self, bit: u32, text: &str) {
        if self.0 & (1u64 << bit) == 0 {
            self.0 |= 1u64 << bit;
            let _ = nexus_abi::trace_line(text);
        }
    }
}

const ONCE_DIAL_FALLBACK: u32 = 0;
const ONCE_DIAL_TARGET: u32 = 1;
const ONCE_DIAL_START: u32 = 2;
const ONCE_DIAL_CONNECTED: u32 = 3;
const ONCE_ACCEPT_WAIT: u32 = 4;
const ONCE_ACCEPT_PENDING: u32 = 5;
const ONCE_ACCEPT_CONNECTED: u32 = 6;
const ONCE_RECV_FAIL: u32 = 7;
const ONCE_HS_INIT_W1: u32 = 8;
const ONCE_HS_INIT_R2: u32 = 9;
const ONCE_HS_RESP_R1: u32 = 10;
const ONCE_HS_RESP_W2: u32 = 11;
const ONCE_ANNOUNCED: u32 = 12;
/// Dial statuses: one bit each from here.
const ONCE_DIAL_STATUS: u32 = 16;

/// The once-line of a failed dial's status.
fn dial_status_line(st: u8) -> (u32, &'static str) {
    match st {
        status::IO => (0, "dbg:dsoftbusd: dial status io"),
        DIAL_TRANSPORT => (1, "dbg:dsoftbusd: dial status rpc_err"),
        DIAL_PROTOCOL => (2, "dbg:dsoftbusd: dial status parse_err"),
        status::NOT_FOUND => (3, "dbg:dsoftbusd: dial status not_found"),
        status::MALFORMED => (4, "dbg:dsoftbusd: dial status malformed"),
        status::TIMED_OUT => (5, "dbg:dsoftbusd: dial status timed_out"),
        _ => (6, "dbg:dsoftbusd: dial status other"),
    }
}

fn attempt_line(n: u32, at_1: &str, at_512: &str, at_4096: &str) {
    let line = match n {
        1 => at_1,
        512 => at_512,
        4096 => at_4096,
        _ => return,
    };
    let _ = nexus_abi::debug_println(line);
}

/// This node's announce to the multicast group and to the peer's declared address. The socket
/// contract has no group join, so a node receives the unicast copy; the multicast copy is sent
/// as before (RFC-0105 §2, Findings of TASK-0370 P1).
fn send_announce(net: &Session, udp: &mut Udp, bytes: &[u8], peer_ip: [u8; 4], once: &mut Once) {
    let _ = udp_send_to(net, udp, MCAST_IP, DISC_PORT, bytes);
    let _ = udp_send_to(net, udp, peer_ip, DISC_PORT, bytes);
    once.trace(ONCE_ANNOUNCED, "dsoftbusd: discovery announce sent");
}

/// Takes every announce the discovery socket holds (its stale `READABLE` edges dropped first);
/// `true` when one came from `peer_device_id`.
fn drain_discovery(
    net: &mut Session,
    udp: &mut Udp,
    peers: &mut PeerLru,
    peer_ips: &mut Vec<(String, [u8; 4])>,
    peer_device_id: &str,
    once: &mut Once,
) -> bool {
    forget_readable(net, udp);
    let mut frame = [0u8; 256];
    let mut from_peer = false;
    loop {
        let (from_ip, n) = match udp_try_recv(net, udp, &mut frame) {
            Ok(Some((from_ip, _port, n))) => (from_ip, n),
            Ok(None) => return from_peer,
            Err(()) => {
                once.line(ONCE_RECV_FAIL, "dsoftbusd: discovery recv FAIL");
                return from_peer;
            }
        };
        match decode_announce_v1(&frame[..n]) {
            Ok(pkt) => {
                let is_peer = pkt.device_id == peer_device_id;
                let entry =
                    PeerEntry::new(pkt.device_id.clone(), pkt.port, pkt.noise_static, pkt.services);
                peers.insert(entry);
                set_peer_ip(peer_ips, &pkt.device_id, from_ip);
                if is_peer {
                    from_peer = true;
                    if peers.peek(peer_device_id).is_some()
                        && get_peer_ip(peer_ips, peer_device_id).is_some()
                    {
                        let _ = nexus_abi::debug_println("dsoftbusd: discovery peer learned");
                    }
                }
            }
            Err(_) => {
                let _ = nexus_abi::debug_println("dsoftbusd: announce ignored (malformed)");
            }
        }
    }
}

/// ONE park of the setup loop: a discovery datagram, the dial's outcome, a connection on the
/// listener, the re-announce deadline, or the session's end (`Err`). Every other event stays
/// queued.
fn park_setup(
    net: &mut Session,
    again: &mut Reannounce,
    udp: u32,
    lid: u32,
    dial: Option<u32>,
) -> Result<(), ()> {
    let woke = again.wait(net, |e| {
        rules::ends(udp, UDP_ENDS, e)
            || rules::ends(lid, ACCEPT_ENDS, e)
            || dial.is_some_and(|d| rules::ends(d, DIAL_ENDS, e))
    });
    match woke {
        Ok(Woke::Event(e)) if rules::session_closed(&e) => Err(()),
        Ok(_) => Ok(()),
        Err(_) => Err(()),
    }
}

/// The dial target: the peer's discovered address and port, else the declared os2vm pair.
fn dial_target(
    peers: &PeerLru,
    peer_ips: &[(String, [u8; 4])],
    peer_device_id: &str,
    fallback: ([u8; 4], u16),
    once: &mut Once,
) -> ([u8; 4], u16) {
    let (mut ip, mut port) = fallback;
    let mut used_discovery_mapping = false;
    if let Some(peer) = peers.peek(peer_device_id) {
        port = peer.port;
        if let Some(mapped_ip) = get_peer_ip(peer_ips, peer_device_id) {
            ip = mapped_ip;
            used_discovery_mapping = true;
        }
    }
    if !used_discovery_mapping {
        once.line(ONCE_DIAL_FALLBACK, "dbg:dsoftbusd: dial fallback no-discovery");
    }
    if once.0 & (1u64 << ONCE_DIAL_TARGET) == 0 {
        once.0 |= 1u64 << ONCE_DIAL_TARGET;
        let _ = nexus_abi::debug_println(if used_discovery_mapping {
            "dbg:dsoftbusd: dial target mode discovery"
        } else {
            "dbg:dsoftbusd: dial target mode fallback"
        });
        let _ = nexus_abi::debug_println(if ip == OS2VM_NODE_A_IP {
            "dbg:dsoftbusd: dial target ip 10.42.0.10"
        } else if ip == OS2VM_NODE_B_IP {
            "dbg:dsoftbusd: dial target ip 10.42.0.11"
        } else if ip == QEMU_USERNET_FALLBACK_IP {
            "dbg:dsoftbusd: dial target ip 10.0.2.15"
        } else {
            "dbg:dsoftbusd: dial target ip other"
        });
        let _ = nexus_abi::debug_println(match port {
            34_567 => "dbg:dsoftbusd: dial target port 34567",
            34_568 => "dbg:dsoftbusd: dial target port 34568",
            _ => "dbg:dsoftbusd: dial target port other",
        });
    }
    (ip, port)
}

pub(crate) fn run_cross_vm_main(
    net: &mut Session,
    local_ip: [u8; 4],
) -> core::result::Result<(), ()> {
    let (device_id, listen_port, peer_ip, peer_port, peer_device_id, key_tag_self, key_tag_peer) =
        if local_ip == OS2VM_NODE_A_IP {
            ("node-a", 34_567u16, OS2VM_NODE_B_IP, 34_568u16, "node-b", 0xD0u8, 0xD1u8)
        } else {
            ("node-b", 34_568u16, OS2VM_NODE_A_IP, 34_567u16, "node-a", 0xD1u8, 0xD0u8)
        };

    // One `UDP_BIND` (v1 retried `WOULD_BLOCK` 50 000 times with a yield each).
    let mut udp = udp_bind(net, local_ip, DISC_PORT)?;
    let _ = nexus_abi::trace_line("dsoftbusd: discovery cross-vm up");

    let mut peers = PeerLru::with_default_capacity();
    let mut peer_ips: Vec<(String, [u8; 4])> = Vec::new();

    // The listener stands before the first announce: a peer that hears us may dial at once.
    let lid = tcp_listen(net, local_ip, listen_port)?;

    let ann = AnnounceV1 {
        device_id: String::from(device_id),
        port: listen_port,
        // SECURITY: bring-up test keys, NOT production custody
        noise_static: nexus_noise_xk::StaticKeypair::from_secret(derive_test_secret(
            key_tag_self,
            listen_port,
        ))
        .public,
        services: alloc::vec!["samgrd".into(), "bundlemgrd".into()],
    };
    let announce = encode_announce_v1(&ann).map_err(|_| ())?;

    let is_initiator = device_id == "node-a";
    let mut fsm: SessionFsm<u32> = SessionFsm::new();
    fsm.set_listening();
    let mut once = Once::default();
    let mut dial_attempts: u32 = 0;
    let mut accept_attempts: u32 = 0;
    let session_setup_start_ns = nexus_abi::nsec().ok().unwrap_or(0);
    let mut session_fail_counted = false;
    let mut again = Reannounce::new(net);

    let (mut transport, mut sock) = 'session_setup: loop {
        if should_send_announce(is_initiator, AnnounceCause::SetupStart) {
            send_announce(net, &mut udp, &announce, peer_ip, &mut once);
            again.sent();
        }
        let mut dialing: Option<Tcp> = None;
        let mut round_start = true;
        let sock = loop {
            let peer_announced = drain_discovery(
                net,
                &mut udp,
                &mut peers,
                &mut peer_ips,
                peer_device_id,
                &mut once,
            );
            if peer_announced && should_send_announce(is_initiator, AnnounceCause::PeerAnnounced) {
                send_announce(net, &mut udp, &announce, peer_ip, &mut once);
                again.sent();
            }
            if is_initiator {
                if should_dial(is_initiator, dialing.is_some(), round_start, peer_announced) {
                    fsm.set_dialing();
                    let (ip, port) = dial_target(
                        &peers,
                        &peer_ips,
                        peer_device_id,
                        (peer_ip, peer_port),
                        &mut once,
                    );
                    once.trace(ONCE_DIAL_START, "dsoftbusd: cross-vm dial start");
                    dial_attempts = dial_attempts.wrapping_add(1);
                    attempt_line(
                        dial_attempts,
                        "dbg:dsoftbusd: dial attempts 1",
                        "dbg:dsoftbusd: dial attempts 512",
                        "dbg:dsoftbusd: dial attempts 4096",
                    );
                    match dial(net, ip, port) {
                        Ok(s) => dialing = Some(s),
                        Err(st) => {
                            let (bit, line) = dial_status_line(st);
                            once.line(ONCE_DIAL_STATUS + bit, line);
                        }
                    }
                }
                round_start = false;
                if let Some(s) = dialing.take() {
                    match dial_state(net, &s) {
                        Dial::Connected => {
                            once.line(ONCE_DIAL_CONNECTED, "dbg:dsoftbusd: dial connected");
                            break s;
                        }
                        Dial::Failed(st) => {
                            let (bit, line) = dial_status_line(st);
                            once.line(ONCE_DIAL_STATUS + bit, line);
                            close(net, s);
                            if should_send_announce(is_initiator, AnnounceCause::DialFailed) {
                                send_announce(net, &mut udp, &announce, peer_ip, &mut once);
                                again.sent();
                            }
                        }
                        Dial::Pending => dialing = Some(s),
                    }
                }
            } else {
                fsm.set_accepting();
                once.trace(ONCE_ACCEPT_WAIT, "dsoftbusd: cross-vm accept wait");
                accept_attempts = accept_attempts.wrapping_add(1);
                attempt_line(
                    accept_attempts,
                    "dbg:dsoftbusd: accept attempts 1",
                    "dbg:dsoftbusd: accept attempts 512",
                    "dbg:dsoftbusd: accept attempts 4096",
                );
                if let Some(s) = try_accept(net, &lid)? {
                    once.line(ONCE_ACCEPT_CONNECTED, "dbg:dsoftbusd: accept connected");
                    break s;
                }
                once.line(ONCE_ACCEPT_PENDING, "dbg:dsoftbusd: accept pending");
            }
            let dial_sock = dialing.as_ref().map(|s| s.handle());
            park_setup(net, &mut again, udp.handle(), lid.handle(), dial_sock)?;
            // The re-announce deadline fired (TASK-0370 P1): a lost announce is sent again.
            if again.take_owed() {
                send_announce(net, &mut udp, &announce, peer_ip, &mut once);
                again.sent();
            }
        };
        // Connected: no re-announce owed (a retried round arms it again with its announce).
        again.stop();
        fsm.set_connected(sock.handle());
        let mut sock = sock;
        fsm.set_handshaking();

        use nexus_noise_xk::{
            StaticKeypair, Transport, XkInitiator, XkResponder, MSG1_LEN, MSG2_LEN, MSG3_LEN,
        };

        let self_static = StaticKeypair::from_secret(derive_test_secret(key_tag_self, listen_port));
        let self_eph_seed = derive_test_secret(0xE0, listen_port);
        let peer_expected_pub =
            StaticKeypair::from_secret(derive_test_secret(key_tag_peer, peer_port)).public;

        let transport_attempt = (|| -> core::result::Result<Transport, ()> {
            let discovered = peers.peek(peer_device_id).map(|peer_entry| peer_entry.noise_static);
            if !identity_binding_matches(discovered, peer_expected_pub) {
                let _ = nexus_abi::debug_println("dsoftbusd: identity mismatch peer=crossvm");
                return Err(());
            }

            let transport = if is_initiator {
                let mut initiator = XkInitiator::new(self_static, peer_expected_pub, self_eph_seed);
                let mut msg1 = [0u8; MSG1_LEN];
                initiator.write_msg1(&mut msg1);
                if stream_write_all(net, &mut sock, &msg1).is_err() {
                    once.line(ONCE_HS_INIT_W1, "dbg:dsoftbusd: hs init write msg1 fail");
                    return Err(());
                }

                let mut msg2 = [0u8; MSG2_LEN];
                if stream_read_exact(net, &mut sock, &mut msg2).is_err() {
                    once.line(ONCE_HS_INIT_R2, "dbg:dsoftbusd: hs init read msg2 fail");
                    return Err(());
                }

                let mut msg3 = [0u8; MSG3_LEN];
                let keys = match initiator.read_msg2_write_msg3(&msg2, &mut msg3) {
                    Ok(k) => k,
                    Err(_) => return Err(()),
                };
                if stream_write_all(net, &mut sock, &msg3).is_err() {
                    return Err(());
                }
                Transport::new(keys)
            } else {
                let mut responder = XkResponder::new(self_static, peer_expected_pub, self_eph_seed);
                let mut msg1 = [0u8; MSG1_LEN];
                if stream_read_exact(net, &mut sock, &mut msg1).is_err() {
                    once.line(ONCE_HS_RESP_R1, "dbg:dsoftbusd: hs resp read msg1 fail");
                    return Err(());
                }
                let mut msg2 = [0u8; MSG2_LEN];
                if responder.read_msg1_write_msg2(&msg1, &mut msg2).is_err() {
                    return Err(());
                }
                if stream_write_all(net, &mut sock, &msg2).is_err() {
                    once.line(ONCE_HS_RESP_W2, "dbg:dsoftbusd: hs resp write msg2 fail");
                    return Err(());
                }
                let mut msg3 = [0u8; MSG3_LEN];
                if stream_read_exact(net, &mut sock, &mut msg3).is_err() {
                    return Err(());
                }
                let keys = match responder.read_msg3_finish(&msg3) {
                    Ok(k) => k,
                    Err(_) => return Err(()),
                };
                Transport::new(keys)
            };

            Ok(transport)
        })();

        match transport_attempt {
            Ok(transport) => {
                fsm.set_ready();
                let now = nexus_abi::nsec().ok().unwrap_or(session_setup_start_ns);
                crate::os::observability::metrics_counter_inc_best_effort("dsoftbusd.session.ok");
                crate::os::observability::metrics_hist_observe_best_effort(
                    "dsoftbusd.handshake.duration_ns",
                    now.saturating_sub(session_setup_start_ns),
                );
                break 'session_setup (transport, sock);
            }
            Err(()) => {
                if !session_fail_counted {
                    session_fail_counted = true;
                    crate::os::observability::metrics_counter_inc_best_effort(
                        "dsoftbusd.session.fail",
                    );
                }
                let action = on_handshake_failure(&mut fsm);
                if action.close_sid.is_some() {
                    close(net, sock);
                    let _ = nexus_abi::debug_println("dbg:dsoftbusd: hs sid close");
                }
                if action.retry {
                    // The next round re-announces and re-dials: the peer's events pace it.
                    let _ = nexus_abi::debug_println("dbg:dsoftbusd: hs retry");
                    continue 'session_setup;
                }
                return Err(());
            }
        }
    };
    let _ = nexus_abi::debug_println("dbg:dsoftbusd: hs transport ready");
    // The FSM names the stream the gateway loops serve.
    if fsm.sid() != Some(sock.handle()) {
        return Err(());
    }

    let mut sess_buf = [0u8; 64];
    let mut pos = 0usize;
    let prefix = b"dsoftbusd: cross-vm session ok ";
    sess_buf[pos..pos + prefix.len()].copy_from_slice(prefix);
    pos += prefix.len();
    let peer_bytes = peer_device_id.as_bytes();
    let n = core::cmp::min(peer_bytes.len(), sess_buf.len() - pos);
    sess_buf[pos..pos + n].copy_from_slice(&peer_bytes[..n]);
    pos += n;
    if let Ok(s) = core::str::from_utf8(&sess_buf[..pos]) {
        let _ = nexus_abi::debug_println(s);
    }

    if run_cross_vm_mux_ladder(is_initiator, &mut transport, net, &mut sock).is_err() {
        let _ = nexus_abi::debug_println("dsoftbus:mux crossvm fail");
        return Err(());
    }

    if !is_initiator {
        return crate::os::gateway::remote_proxy::run_remote_proxy_loop(
            &mut transport,
            net,
            &mut sock,
        );
    }

    crate::os::gateway::local_ipc::run_local_ipc_loop(&mut transport, net, &mut sock)
}
