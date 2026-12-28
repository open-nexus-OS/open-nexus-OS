// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Node B's selftest plays the unlisted device (TASK-0030 P1, RFC-0128 §5): from ONE
//! UDP client socket of its own (socket contract v2), a burst of announces of a self-certified
//! id that no policy pins, to the discovery group, then MSG1-shaped datagrams to node A's session
//! port. Node A must refuse all of it before any state (`peer refused (acl)`, `rate-limit active
//! (discovery)`, `msg1 refused (unadmitted)`) — node A's lines and its `PEERS` answer are the
//! proof; this side only reports that the stack took the datagrams.
//!
//! The intruder's static key is a fixed PUBLIC test constant (no secret exists: nothing ever
//! completes a handshake with it); its id is that key's fingerprint, so the announce passes
//! self-certification and is refused at admission, not earlier.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU 2-VM ladder (`just test-os os2vm`, node B sends, node A refuses)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use dsoftbus_core::discovery::DeviceId;
use dsoftbus_core::transport::{ConnectionId, Header, PacketType};
use nexus_discovery_packet::{encode_announce_v1, AnnounceV1};
use nexus_net::wire::{WireAddr, LOG2_MIN, UDP_LOG2_DEFAULT};

use crate::os_lite::net::Net;

/// The discovery group and port (RFC-0128 §5).
const GROUP: WireAddr = WireAddr { ip: [239, 42, 0, 1], port: 37020 };
/// Node A's session endpoint.
const NODE_A_SESSION: WireAddr = WireAddr { ip: [10, 42, 0, 10], port: 34567 };
/// The announce flood: `WAVES` waves of `PER_WAVE` announces, `WAVE_GAP_MS` apart — ~120/s for
/// about a second, twelve times the global discovery bucket's refill (10/s, burst 20). A wave
/// fits the receiving stack's UDP socket buffer (8 datagrams, nexus-net-os `LIB_PACKETS`): one
/// burst of 120 overflowed it and only ~24 announces reached node A, so whether the bucket was
/// seen refusing was luck (2026-12-11).
const WAVES: usize = 20;
const PER_WAVE: usize = 6;
const WAVE_GAP_MS: u64 = 50;
/// MSG1 datagrams: the relay drops every Nth session frame per direction (N ≥ 2 on a lossy
/// lane), so two consecutive ones cannot both be lost; node A prints ≤ 8 refusal lines.
const MSG1S: usize = 2;
/// The intruder's static public key — a test constant, pinned by nothing.
const INTRUDER_STATIC: [u8; 32] = [0x5a; 32];
/// The port the intruder claims for its sessions.
const INTRUDER_PORT: u16 = 34567;
/// The stack's time to take the burst out of the ring before the session closes it.
const SETTLE_MS: u64 = 500;

fn announce() -> Result<Vec<u8>, ()> {
    let id = DeviceId::from_static_key(&INTRUDER_STATIC);
    let pkt = AnnounceV1 {
        device_id: String::from(id.as_str()),
        port: INTRUDER_PORT,
        noise_static: INTRUDER_STATIC,
        services: Vec::new(),
    };
    encode_announce_v1(&pkt).map_err(|_| ())
}

/// A MSG1 header (a connection id no session owns) and a Noise-XK-message-1-sized body.
fn msg1() -> [u8; 12 + 48] {
    let mut d = [0u8; 12 + 48];
    let hdr = Header { kind: PacketType::Msg1, dcid: ConnectionId(0x5e1f_0001), pn: 0 };
    d[..12].copy_from_slice(&hdr.encode());
    d
}

/// The intruder's id (32 hex digits), for node A's absence check.
pub(crate) fn intruder_id() -> [u8; 32] {
    *DeviceId::from_static_key(&INTRUDER_STATIC).as_bytes()
}

/// Sends the burst from one client socket of a fresh net session; `Ok` once every datagram was
/// queued to the stack and it had `SETTLE_MS` to send them. The caller must not hold the
/// harness timer (`Net::open` binds it).
pub(crate) fn send_burst() -> Result<(), ()> {
    // Insight for a red 2-VM run: the step that failed (no data).
    let fail = |step: &str| {
        crate::markers::emit_line(&alloc::format!("selftest-client: intruder fail step={step}"))
    };
    let pkt = announce().map_err(|_| fail("encode"))?;
    let Some(mut net) = Net::open() else {
        fail("net-open");
        return Err(());
    };
    let at = WireAddr { ip: [0; 4], port: 0 };
    let sent = match net.session.udp_bind(at, LOG2_MIN, UDP_LOG2_DEFAULT) {
        Ok(mut sock) => {
            let h = sock.handle();
            let mut queued = true;
            for _ in 0..WAVES {
                for _ in 0..PER_WAVE {
                    queued &= net.session.send_to(&mut sock, GROUP, &pkt).is_ok();
                }
                // Asleep on the witness timer between waves (no event is wanted).
                let _ = net.wait_for(WAVE_GAP_MS, |_| false);
            }
            let m = msg1();
            for _ in 0..MSG1S {
                queued &= net.session.send_to(&mut sock, NODE_A_SESSION, &m).is_ok();
            }
            // Asleep on the witness timer while the stack drains the ring (no event is wanted).
            let _ = net.wait_for(SETTLE_MS, |_| false);
            let _ = net.session.close(h);
            if !queued {
                fail("queue");
            }
            queued
        }
        Err(_) => {
            fail("bind");
            false
        }
    };
    net.finish();
    if sent {
        Ok(())
    } else {
        Err(())
    }
}
