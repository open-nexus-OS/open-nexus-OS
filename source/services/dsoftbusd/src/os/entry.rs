// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Small entry/wiring helpers shared by os_entry flow: the session with netstackd, the
//! local address (the `IF_INFO` level, then the session's `ADDR` edge — no retry loop, no
//! fallback address: RFC-0105 §2 declares the address profile), the declared HOLD.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Covered transitively by dsoftbusd QEMU proofs.
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use crate::os::netstack::rules;
use crate::os::netstack::stream_io::park;
use crate::os::netstack::Session;

pub(crate) const DEFAULT_LOCAL_IP: [u8; 4] = crate::os::entry_pure::QEMU_USERNET_FALLBACK_IP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OsTransportSelection {
    QuicUdp,
}

pub(crate) fn select_os_transport_for_session() -> OsTransportSelection {
    // OS QUIC v2 datapath runs over UDP datagrams with explicit Noise XK
    // handshake framing (no fallback marker on this path).
    let _ = nexus_abi::trace_line("dsoftbusd: transport selected quic");
    OsTransportSelection::QuicUdp
}

#[inline]
pub(crate) fn is_cross_vm_ip(local_ip: [u8; 4]) -> bool {
    crate::os::entry_pure::is_cross_vm_ip(local_ip)
}

/// The declared HOLD of the single-VM session path (network family HOLD until the joint
/// replanning, tasks/milestones/hardware-network.md step N5): the daemon stays alive and
/// blocks in the kernel on a fence nobody signals — zero CPU, no error exit for init's
/// supervision to count, no `yield_()` spin. Until TASK-0324 P7 this daemon never got here at
/// all: a 10 000-yield slot probe at Idle QoS wedged it for every proof boot, and the
/// bring-up failures below each spun a core forever.
pub(crate) fn hold_forever(marker: &str) -> ! {
    let _ = nexus_abi::debug_println(marker);
    park_forever()
}

/// The same kernel wait without a line: a path that is simply done (the selftest server after
/// its session) parks here instead of the `yield_()` loop it used to spin in.
pub(crate) fn park_forever() -> ! {
    if let Ok(fence) = nexus_abi::fence_create() {
        while nexus_abi::fence_wait(fence, 1, 0).is_ok() {}
    }
    // No fence (ABI refused): block on our own server endpoint instead; a request that
    // lands there is dropped (the single-VM server is not up — the caller's probe times out
    // exactly as it did while the daemon was wedged).
    let server = nexus_service_topology::slots::dsoftbusd::SERVER;
    loop {
        let mut hdr = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
        let mut buf = [0u8; 16];
        let _ =
            nexus_abi::ipc_recv_v1(server.recv, &mut hdr, &mut buf, nexus_abi::IPC_SYS_TRUNCATE, 0);
    }
}

/// Opens the session with netstackd on dsoftbusd's declared pairs (provisioned before the task
/// runs, TASK-0324 P4); `OPEN` is answered before the daemon's procedures start.
pub(crate) fn open_netstack() -> core::result::Result<Session, ()> {
    let _ = nexus_abi::trace_line("dsoftbusd: entry");
    match crate::os::netstack::open_session() {
        Ok(net) => Ok(net),
        Err(()) => {
            let _ = nexus_abi::debug_println("dsoftbusd: netstackd slots fail");
            Err(())
        }
    }
}

/// The interface's address: the `IF_INFO` level, and while it has none one park per `ADDR`
/// edge (stale `ADDR` edges go before the level is read, so a change after the read wakes us).
/// A session that cannot answer HOLDS — the daemon has nothing to serve without an address.
pub(crate) fn resolve_local_ip(net: &mut Session) -> [u8; 4] {
    let _ = nexus_abi::trace_line("dsoftbusd: waiting for local ip");
    let mut waited = false;
    let local_ip = loop {
        net.discard(rules::address_changed);
        match net.if_info() {
            Ok(info) => {
                if let Some(ip) = info.configured() {
                    break ip;
                }
            }
            Err(_) => hold_forever("dsoftbusd: local ip rpc fail"),
        }
        if !waited {
            waited = true;
            let _ = nexus_abi::trace_line("dsoftbusd: local ip wait");
        }
        if park(net, nexus_net::layout::SESSION_SOCK, &[nexus_net::layout::event::ADDR]).is_err() {
            hold_forever("dsoftbusd: local ip rpc fail");
        }
    };
    let _ = nexus_abi::trace_line("dsoftbusd: local ip ok");
    let _ = nexus_abi::trace_line("dsoftbusd: ip phase done");
    local_ip
}

pub(crate) fn rebuild_peer_ips(
    peers: &nexus_peer_lru::PeerLru,
    ips: &mut alloc::vec::Vec<(alloc::string::String, [u8; 4])>,
) {
    crate::os::entry_pure::rebuild_peer_ips(peers, ips);
}

pub(crate) fn set_peer_ip(
    ips: &mut alloc::vec::Vec<(alloc::string::String, [u8; 4])>,
    device_id: &str,
    ip: [u8; 4],
) {
    crate::os::entry_pure::set_peer_ip(ips, device_id, ip);
}

pub(crate) fn get_peer_ip(
    ips: &[(alloc::string::String, [u8; 4])],
    device_id: &str,
) -> Option<[u8; 4]> {
    crate::os::entry_pure::get_peer_ip(ips, device_id)
}

/// SECURITY: bring-up test keys, NOT production custody.
pub(crate) fn derive_test_secret(tag: u8, port: u16) -> [u8; 32] {
    crate::os::entry_pure::derive_test_secret(tag, port)
}
