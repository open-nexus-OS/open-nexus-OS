// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Single-VM discovery and dual-node bring-up runner — one announce, discovery as the
//! UDP socket's `READABLE` edges, Noise-XK initiator/responder handshake over two loopback TCP
//! sockets whose reads and writes park on their own events, and peer-IP management.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: No tests
//! ADR: docs/adr/0005-dsoftbus-architecture.md
//! Single-VM discovery + dual-node bring-up runner.

use alloc::string::String;
use alloc::vec::Vec;
use nexus_discovery_packet::{decode_announce_v1, encode_announce_v1, AnnounceV1};
use nexus_noise_xk::{
    StaticKeypair, Transport, XkInitiator, XkResponder, MSG1_LEN, MSG2_LEN, MSG3_LEN,
};
use nexus_peer_lru::{PeerEntry, PeerLru};

use crate::os::entry::hold_forever;
use crate::os::netstack::stream_io::{tcp_accept, tcp_connect, tcp_listen};
use crate::os::netstack::udp_io::{udp_bind, udp_recv, udp_send_to};
use crate::os::netstack::{stream_read_exact, stream_write_all, Session, Udp};

fn set_peer_ip(peers: &PeerLru, ips: &mut Vec<(String, [u8; 4])>, device_id: &str, ip: [u8; 4]) {
    crate::os::entry::set_peer_ip(ips, device_id, ip);
    crate::os::entry::rebuild_peer_ips(peers, ips);
}

fn get_peer_ip(ips: &[(String, [u8; 4])], device_id: &str) -> Option<[u8; 4]> {
    crate::os::entry::get_peer_ip(ips, device_id)
}

/// The discovery socket on `0.0.0.0:<disc_port>` — one `UDP_BIND` (v1 retried `WOULD_BLOCK`;
/// v2 answers once). A refused bind HOLDS.
pub(crate) fn bind_discovery_udp(net: &mut Session, disc_port: u16) -> Udp {
    let _ = nexus_abi::trace_line("dsoftbusd: udp bind begin");
    let Ok(udp) = udp_bind(net, [0, 0, 0, 0], disc_port) else {
        hold_forever("dsoftbusd: udp bind rpc timeout");
    };
    let _ = nexus_abi::trace_line("dsoftbusd: udp bind ok");
    let _ = nexus_abi::trace_line("dsoftbusd: discovery up (udp loopback)");
    udp
}

pub(crate) fn run_single_vm_dual_node_bringup(
    net: &mut Session,
    mut udp: Udp,
    disc_port: u16,
    port: u16,
) -> core::result::Result<crate::os::entry::OsTransportSelection, ()> {
    // Bounded peer cache (Phase 1): keep a small, deterministic LRU of recently seen peers.
    let mut peers = PeerLru::with_default_capacity();
    let mut peer_ips: Vec<(String, [u8; 4])> = Vec::new();

    let node_b_device_id = "node-b";
    let node_b_port: u16 = 34_568;
    // ONE announce of node-b to this node's own address (the stack's hairpin delivers it).
    let ann_b = AnnounceV1 {
        device_id: String::from(node_b_device_id),
        port: node_b_port,
        // SECURITY: bring-up test keys, NOT production custody
        noise_static: StaticKeypair::from_secret(crate::os::entry::derive_test_secret(
            0xD1,
            node_b_port,
        ))
        .public,
        services: alloc::vec!["dsoftbusd".into()],
    };
    if let Ok(bytes) = encode_announce_v1(&ann_b) {
        let local_ip = crate::os::entry::DEFAULT_LOCAL_IP;
        let _ = udp_send_to(net, &mut udp, local_ip, disc_port, &bytes);
    }
    let _ = nexus_abi::trace_line("dsoftbusd: discovery announce sent");

    // Discovery = the socket's datagrams; an empty ring parks on its `READABLE` edge.
    let mut frame = [0u8; 256];
    loop {
        let Ok((from_ip, _from_port, n)) = udp_recv(net, &mut udp, &mut frame) else {
            let _ = nexus_abi::debug_println("dsoftbusd: udp recv FAIL");
            return Err(());
        };
        let Ok(pkt) = decode_announce_v1(&frame[..n]) else {
            continue; // a malformed announce is ignored, as before
        };
        let entry = PeerEntry::new(pkt.device_id.clone(), pkt.port, pkt.noise_static, pkt.services);
        peers.insert(entry);
        set_peer_ip(&peers, &mut peer_ips, &pkt.device_id, from_ip);
        if peers.peek(node_b_device_id).is_some() {
            let _ = nexus_abi::debug_println("dsoftbusd: discovery peer found device=local");
            break;
        }
    }

    // One `TCP_LISTEN` each (v1 retried `WOULD_BLOCK` 50 000 times; v2 answers once).
    if tcp_listen(net, [0, 0, 0, 0], port).is_err() {
        hold_forever("dsoftbusd: listen FAIL");
    }
    let _ = nexus_abi::trace_line("dsoftbusd: os transport up (udp+tcp)");
    let transport_selection = crate::os::entry::select_os_transport_for_session();

    let port_b: u16 = 34_568;
    let Ok(lid_b) = tcp_listen(net, [0, 0, 0, 0], port_b) else {
        hold_forever("dsoftbusd: listen port_b FAIL");
    };

    let Some(peer_b) = peers.peek(node_b_device_id) else {
        hold_forever("dsoftbusd: discovery missing peer=node-b");
    };
    let Some(peer_ip) = get_peer_ip(&peer_ips, node_b_device_id) else {
        hold_forever("dsoftbusd: discovery peer ip missing");
    };
    let peer_ip = if peer_b.port == 34_567 || peer_b.port == 34_568 {
        crate::os::entry::DEFAULT_LOCAL_IP
    } else {
        peer_ip
    };
    let peer_b_port = peer_b.port;

    let _ = nexus_abi::trace_line("dsoftbusd: session connect peer=node-b");
    if peer_b_port == 34_568 {
        let _ = nexus_abi::trace_line("dsoftbusd: connect portB ok");
    } else {
        let _ = nexus_abi::debug_println("dsoftbusd: connect portB BAD");
    }
    if peer_ip == crate::os::entry::DEFAULT_LOCAL_IP {
        let _ = nexus_abi::trace_line("dsoftbusd: connect ip loopback ok");
    } else {
        let _ = nexus_abi::debug_println("dsoftbusd: connect ip loopback BAD");
    }

    // The dial parks on `CONNECTED|ERROR`; the accept on the listener's `ACCEPTED`.
    let connect_result = tcp_connect(net, peer_ip, peer_b_port);
    let accept_result = tcp_accept(net, &lid_b);
    let (mut sock_a, mut sock_b) = match (connect_result, accept_result) {
        (Ok(a), Ok(b)) => (a, b),
        _ => {
            hold_forever("dsoftbusd: dual-node connect FAIL");
        }
    };

    let node_a_static =
        StaticKeypair::from_secret(crate::os::entry::derive_test_secret(0xD0, port_b));
    let node_a_eph_seed = crate::os::entry::derive_test_secret(0xE0, port_b);
    let node_b_static =
        StaticKeypair::from_secret(crate::os::entry::derive_test_secret(0xD1, port_b));
    let node_b_eph_seed = crate::os::entry::derive_test_secret(0xE1, port_b);

    let Some(peer_b) = peers.peek(node_b_device_id) else {
        hold_forever("dsoftbusd: discovery missing peer=node-b");
    };
    if peer_b.noise_static != node_b_static.public {
        hold_forever("dsoftbusd: identity mismatch peer=node-b");
    }
    let node_b_pub_expected = peer_b.noise_static;
    let node_a_pub_expected = node_a_static.public;

    let mut initiator = XkInitiator::new(node_a_static, node_b_pub_expected, node_a_eph_seed);
    let mut responder = XkResponder::new(node_b_static, node_a_pub_expected, node_b_eph_seed);

    let mut msg1 = [0u8; MSG1_LEN];
    initiator.write_msg1(&mut msg1);
    if stream_write_all(net, &mut sock_a, &msg1).is_err() {
        hold_forever("dsoftbusd: dual-node msg1 write FAIL");
    }

    let mut msg1_recv = [0u8; MSG1_LEN];
    if stream_read_exact(net, &mut sock_b, &mut msg1_recv).is_err() {
        hold_forever("dsoftbusd: dual-node msg1 read FAIL");
    }
    let mut msg2 = [0u8; MSG2_LEN];
    if responder.read_msg1_write_msg2(&msg1_recv, &mut msg2).is_err() {
        hold_forever("dsoftbusd: dual-node msg2 gen FAIL");
    }
    if stream_write_all(net, &mut sock_b, &msg2).is_err() {
        hold_forever("dsoftbusd: dual-node msg2 write FAIL");
    }

    let mut msg2_recv = [0u8; MSG2_LEN];
    if stream_read_exact(net, &mut sock_a, &mut msg2_recv).is_err() {
        hold_forever("dsoftbusd: dual-node msg2 read FAIL");
    }
    let mut msg3 = [0u8; MSG3_LEN];
    let transport_a = match initiator.read_msg2_write_msg3(&msg2_recv, &mut msg3) {
        Ok(keys) => Transport::new(keys),
        Err(_) => {
            hold_forever("dsoftbusd: dual-node msg3 gen FAIL");
        }
    };
    if stream_write_all(net, &mut sock_a, &msg3).is_err() {
        hold_forever("dsoftbusd: dual-node msg3 write FAIL");
    }

    let mut msg3_recv = [0u8; MSG3_LEN];
    if stream_read_exact(net, &mut sock_b, &mut msg3_recv).is_err() {
        hold_forever("dsoftbusd: dual-node msg3 read FAIL");
    }
    let transport_b = match responder.read_msg3_finish(&msg3_recv) {
        Ok(keys) => Transport::new(keys),
        Err(nexus_noise_xk::NoiseError::StaticKeyMismatch) => {
            hold_forever("dsoftbusd: identity mismatch peer=nodeA");
        }
        Err(_) => {
            hold_forever("dsoftbusd: dual-node handshake FAIL");
        }
    };

    let _ = transport_a;
    let _ = transport_b;

    let _ = nexus_abi::trace_line("dsoftbusd: identity bound peer=node-b");
    let _ = nexus_abi::trace_line("dsoftbusd: dual-node session ok");
    let _ = nexus_service_entry::ready("dsoftbusd: ready");
    nexus_log::info("dsoftbusd", |line| {
        line.text("dsoftbusd: ready");
    });

    Ok(transport_selection)
}
