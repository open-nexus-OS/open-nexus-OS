// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The network driver ended under traffic, and back (RFC-0134, RFC-0105 §1, TASK-0377
//! P2). The harness reads a stream of known length and content from the lab's peer
//! (`nx lab bulk`). Once bytes have arrived in two reads — the device receives — it asks this
//! machine's network driver to end itself (`netring::control::OP_SELFTEST_CRASH`: no register
//! written, nobody told), and goes on reading. The driver dies with its device running; init
//! restarts it; the new one resets the device, claims it and attaches its ring again; the stack
//! kept the socket. `ok` needs every byte in order AND init's record of exactly one restart more:
//! a stream that ended through the old driver is no proof. Without traffic nothing is ended and
//! the line says `skipped`.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: the QEMU kill lane (`just ci-os-net-kill`), which also judges the driver's,
//!   the kernel's and init's own lines in order; the board built with `NEXUS_LAB_BULK_ADDR`

use nexus_driverkit::netring::control;
use nexus_net::client::Tcp;
use nexus_net::layout::event;
use nexus_net::wire::WireAddr;
use nexus_service_topology::slots::selftest_client::{EMACD, VIRTIONETD};

use super::Net;
use crate::markers::{self as m, emit_bytes, emit_line, emit_u64};
use crate::os_lite::probes::pinched_restart::restart_count;

/// The lane's peer: user-mode networking maps the gateway to the host's loopback.
const LAB_ON_QEMU: WireAddr = WireAddr { ip: [10, 0, 2, 2], port: 12_500 };
/// The stream's length (`nx lab bulk`'s default).
const TOTAL: usize = 8 * 1024 * 1024;
/// The pattern's period: the byte at position `p` is `p % PERIOD`.
const PERIOD: usize = 251;
/// The driver is ended once this much arrived: far more than one window is still to come.
const END_AT: usize = 1024 * 1024;
/// The FAIL witness of one silence: init's backoff, the driver's start, a link's negotiation and
/// the peer's own retransmission back-off are inside it.
const SILENCE_MS: u64 = 30_000;

/// The network driver of this machine: its request endpoint and its service name.
fn driver(board: bool) -> (u32, &'static str) {
    if board {
        (EMACD.send, "emacd")
    } else {
        (VIRTIONETD.send, "virtionetd")
    }
}

/// Where the peer is; `None` on a board whose image names none: its driver is not ended.
pub(crate) fn peer(board: bool) -> Option<WireAddr> {
    if board {
        crate::os_lite::tls_fetch::parse_endpoint(option_env!("NEXUS_LAB_BULK_ADDR")?)
    } else {
        Some(LAB_ON_QEMU)
    }
}

/// What the stream showed.
struct Read {
    /// Bytes that arrived in order.
    bytes: usize,
    /// The stream had exactly `TOTAL` bytes of the pattern.
    whole: bool,
    /// The driver was asked to end.
    ended: bool,
    /// The longest silence after that.
    gap_ms: u64,
}

/// The proof's one step.
pub(crate) fn driver_restart_proof(net: &mut Net, board: bool, peer: WireAddr) {
    let (endpoint, service) = driver(board);
    let before = restart_count(service);
    let Some(mut stream) = net.connect(peer) else {
        emit_line(m::M_SELFTEST_NET_DRIVER_KILL_SKIPPED_NO_TRAFFIC);
        return;
    };
    let read = read_through(net, &mut stream, endpoint);
    net.close(stream);
    if !read.ended {
        emit_line(m::M_SELFTEST_NET_DRIVER_KILL_SKIPPED_NO_TRAFFIC);
        return;
    }
    let restarts = restart_count(service).saturating_sub(before);
    emit_bytes(if read.whole && restarts == 1 {
        m::M_SELFTEST_NET_DRIVER_RESTART_OK_BYTES.as_bytes()
    } else {
        m::M_SELFTEST_NET_DRIVER_RESTART_FAIL_BYTES.as_bytes()
    });
    emit_u64(read.bytes as u64);
    emit_bytes(b" gap_ms=");
    emit_u64(read.gap_ms);
    emit_bytes(b" restarts=");
    emit_u64(u64::from(restarts));
    emit_bytes(b")\n");
}

/// Reads the stream to its end and ends the driver at `END_AT`, if bytes came in more than one
/// read by then.
fn read_through(net: &mut Net, stream: &mut Tcp, driver: u32) -> Read {
    let mut read = Read { bytes: 0, whole: false, ended: false, gap_ms: 0 };
    let mut chunk = [0u8; 1024];
    let mut arrivals = 0u32;
    let mut last = now_ms();
    let handle = stream.handle();
    loop {
        let n = net.session.read(stream, &mut chunk);
        if n > 0 {
            if chunk[..n].iter().enumerate().any(|(k, b)| *b != ((read.bytes + k) % PERIOD) as u8) {
                return read;
            }
            read.bytes += n;
            let now = now_ms();
            if read.ended {
                read.gap_ms = read.gap_ms.max(now.saturating_sub(last));
            }
            last = now;
            if !read.ended && read.bytes >= END_AT && arrivals > 1 {
                let frame = control::request(control::OP_SELFTEST_CRASH);
                if nexus_ipc::exchange::send_request(driver, &frame).is_err() {
                    return read;
                }
                read.ended = true;
            }
            continue;
        }
        // Stale edges go before the level is read again; one raised after it is kept.
        net.session.discard(|e| e.sock == handle && e.kind == event::READABLE);
        if stream.readable() > 0 {
            continue;
        }
        if stream.finished() {
            read.whole = read.bytes == TOTAL;
            return read;
        }
        let woke = net.wait_for(SILENCE_MS, |e| {
            e.sock == handle && matches!(e.kind, event::READABLE | event::CLOSED | event::ERROR)
        });
        match woke {
            Some(e) if e.kind == event::ERROR => return read,
            Some(_) => arrivals += 1,
            None => return read,
        }
    }
}

fn now_ms() -> u64 {
    nexus_abi::nsec().unwrap_or(0) / 1_000_000
}
