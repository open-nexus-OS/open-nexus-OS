// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Phase 11 of 12 — remote: the os2vm ladder through dsoftbusd's local API (RFC-0128,
//! TASK-0331 P0, TASK-0024/0030/0038/0040 P1). The selftest is a TEST ACTOR here and takes its
//! role from its own address (dsoftbusd has no role):
//!   - node A (10.42.0.10): the remote ladder (resolve, bundle query, statefs rw, packagefs
//!     stat/open/read/close), a 256 KiB diag transfer with its recovery and backpressure read from
//!     that transfer's own counter deltas, ping, the cross-node trace (B's span record read back
//!     through `obs/logs`), obs logs/metrics reads, the acl verdicts from its peer table after B's
//!     intruder burst, and the obs rate limit;
//!   - node B (10.42.0.11): a logd record with a known scope (A reads it), an obs read of A that
//!     A must refuse (acl), and the intruder burst.
//! Every `ok` follows the behaviour it names on THIS node; a step that is not proven prints its
//! FAIL line (or, for the loss-only proofs, nothing). Waits that need another node re-ask on one
//! deadline each (`dsoftbus::pace`); a remote call itself is bounded by dsoftbusd. No yield.
//! `SELFTEST: mux pri control ok` is not proven here: the local API is synchronous (one call
//! outstanding), so no control call can be answered while a bulk transfer of the same caller
//! runs.
//!
//! On the board (TASK-0331 P1) the phase runs ONE step, the real link's ladder: the peer is the
//! desk's lab node (`nx lab peer`), known by the id the image was built with
//! (`NEXUS_LAB_BUS_PEER`, never printed). The selftest awaits it in `PEERS`, sends the same
//! 256 KiB diag transfer and pings — the rungs whose asker is the device. Everything the desk
//! asks (bulk down, the resolve with its trace, a refused right, the stranger) is dsoftbusd's
//! to answer and the desk's summary to show; the selftest stays an observer of this node. An
//! image built without the id says `skipped` — neither ok nor FAIL.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU 2-VM ladder (`just test-os os2vm`, `tools/os2vm.sh`, both nodes);
//!   single-VM profiles skip this phase (no 10.42.0.0/24 address); the board step is judged
//!   with the desk's summary by `scripts/board-test.sh` section 3e.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

extern crate alloc;

use alloc::format;

use crate::markers::{self as m, emit_line};
use crate::os_lite::context::PhaseCtx;
use crate::os_lite::dsoftbus::bus::{self, reason, BusErr};
use crate::os_lite::dsoftbus::pace::Pace;
use crate::os_lite::dsoftbus::{intruder, obs, remote_fs};
use crate::os_lite::ipc::routing::route_with_retry;
use crate::os_lite::services::logd::logd_append_status_v2;

const NODE_A_IP: [u8; 4] = [10, 42, 0, 10];
const NODE_B_IP: [u8; 4] = [10, 42, 0, 11];
/// The os2vm pins (policies/base.toml `[remote_principal]`): node A may read B's obs, node B
/// may not read A's.
const NODE_A_ID: &[u8] = b"09ee9c8422b722a17561fdfdc083233e";
const NODE_B_ID: &[u8] = b"a553711bcdb14e7e9dbfbcddc358a54d";

/// The record node B appends and node A reads back (a fixed text, nothing secret).
const OBS_SCOPE: &[u8] = b"selftest.obs";
const OBS_RECORD: &[u8] = b"obs record of the peer selftest";
/// dsoftbusd's span records (`span trace=<T> parent=<S> span=<id> root=<hex8>`).
const TRACE_SCOPE: &[u8] = b"dsoftbusd.trace";
const SESSION_OK_COUNTER: &[u8] = b"dsoftbusd.session.ok";

const DIAG_BYTES: u32 = 262_144;
/// Obs requests against the peer's bucket (burst 8).
const RATE_REQUESTS: usize = 12;

/// Waits for the other node: admission, B's record, A's refusal counter.
const PEER_WAIT_MS: u64 = 120_000;
const RECORD_WAIT_MS: u64 = 60_000;
const ACL_WAIT_MS: u64 = 60_000;
const ASK_STEP_MS: u64 = 500;
/// Paging an obs stream (one page per step keeps the reads under the peer's 4/s bucket).
const SCAN_MS: u64 = 15_000;
const SCAN_STEP_MS: u64 = 300;

pub(crate) fn run(ctx: &mut PhaseCtx) -> core::result::Result<(), ()> {
    if ctx.board {
        real_link();
        return Ok(());
    }
    if !ctx.os2vm {
        return Ok(());
    }
    let node_a = ctx.local_ip == Some(NODE_A_IP);
    let node_b = ctx.local_ip == Some(NODE_B_IP);
    if !node_a && !node_b {
        return Ok(());
    }
    let Some(mut pace) = Pace::bind() else {
        emit_line(m::M_SELFTEST_BUS_PEER_FAIL);
        return Ok(());
    };
    if node_a {
        node_a_ladder(&mut pace);
        pace.close();
    } else {
        node_b_steps(pace);
    }
    Ok(())
}

/// The desk's lab peer this image admits: its id, given at build time. Anything that is not a
/// well-formed id is no peer.
fn lab_peer() -> Option<&'static [u8]> {
    let id = option_env!("NEXUS_LAB_BUS_PEER")?.as_bytes();
    (id.len() == 32 && id.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))).then_some(id)
}

/// The board's step: the device's rungs of the real link's ladder against the lab peer.
fn real_link() {
    let Some(id) = lab_peer() else {
        emit_line(m::M_SELFTEST_BUS_REAL_LINK_SKIPPED_NO_LAB_PEER);
        return;
    };
    let Some(mut pace) = Pace::bind() else {
        emit_line(m::M_SELFTEST_BUS_PEER_FAIL);
        return;
    };
    // The lab peer is found by the group and admitted by the image's row; the desk dials.
    let Some(peer) = await_peer(&mut pace, id) else {
        emit_line(m::M_SELFTEST_BUS_PEER_FAIL);
        pace.close();
        return;
    };
    // The transfer waits for the session; PING answers only over an up one.
    transfer(peer);
    match bus::ping(peer) {
        Ok(rtt) if rtt > 0 => emit_line(&format!("{}{})", m::M_SELFTEST_BUS_PING_OK_RTT_US, rtt)),
        _ => emit_line(m::M_SELFTEST_BUS_PING_FAIL),
    }
    pace.close();
}

/// The `peer` index of the admitted peer `id`, re-asking `PEERS` until it is there.
fn await_peer(pace: &mut Pace, id: &[u8]) -> Option<u8> {
    let mut w = pace.window(PEER_WAIT_MS, ASK_STEP_MS);
    loop {
        if let Some(i) = bus::peers().ok().and_then(|p| p.index_of(id)) {
            return Some(i);
        }
        if !w.next() {
            return None;
        }
    }
}

fn verdict(ok: bool, yes: &str, no: &str) {
    emit_line(if ok { yes } else { no });
}

fn node_a_ladder(pace: &mut Pace) {
    let Some(peer) = await_peer(pace, NODE_B_ID) else {
        emit_line(m::M_SELFTEST_BUS_PEER_FAIL);
        return;
    };
    // The remote ladder (each call waits for the session while one is coming).
    verdict(
        bus::resolve(peer, b"bundlemgrd") == Ok(0),
        m::M_SELFTEST_REMOTE_RESOLVE_OK,
        m::M_SELFTEST_REMOTE_RESOLVE_FAIL,
    );
    verdict(
        bus::bundle_list(peer).is_ok(),
        m::M_SELFTEST_REMOTE_QUERY_OK,
        m::M_SELFTEST_REMOTE_QUERY_FAIL,
    );
    verdict(
        remote_fs::statefs_rw_roundtrip(peer).is_ok(),
        m::M_SELFTEST_REMOTE_STATEFS_RW_OK,
        m::M_SELFTEST_REMOTE_STATEFS_RW_FAIL,
    );
    verdict(
        remote_fs::pkgfs_read_once(peer, "pkg:/system/build.prop", 64).is_ok(),
        m::M_SELFTEST_REMOTE_PKGFS_READ_OK,
        m::M_SELFTEST_REMOTE_PKGFS_READ_FAIL,
    );
    transfer(peer);
    match bus::ping(peer) {
        Ok(rtt) if rtt > 0 => emit_line(&format!("{}{})", m::M_SELFTEST_BUS_PING_OK_RTT_US, rtt)),
        _ => emit_line(m::M_SELFTEST_BUS_PING_FAIL),
    }
    trace_cross_node(pace, peer);
    // B's record: B may still be on its way to it — re-ask on one deadline.
    let mut w = pace.window(RECORD_WAIT_MS, ASK_STEP_MS);
    let record = loop {
        if obs::scan_logs(peer, OBS_SCOPE, &mut w, |msg| msg == OBS_RECORD) == Ok(true) {
            break true;
        }
        if !w.next() {
            break false;
        }
    };
    verdict(record, m::M_SELFTEST_OBS_LOGS_READ_OK, m::M_SELFTEST_OBS_LOGS_READ_FAIL);
    let mut w = pace.window(SCAN_MS, SCAN_STEP_MS);
    let sessions = obs::find_series(peer, SESSION_OK_COUNTER, &mut w);
    verdict(
        matches!(sessions, Ok(Some(n)) if n >= 1),
        m::M_SELFTEST_OBS_METRICS_READ_OK,
        m::M_SELFTEST_OBS_METRICS_READ_FAIL,
    );
    // One `bus stats` line per live session on this node (dsoftbusd prints it).
    let _ = bus::stats();
    acl_verdicts(pace);
    // Last: it spends this node's obs tokens at B.
    let mut refused = false;
    for _ in 0..RATE_REQUESTS {
        refused |=
            obs::logs_page(peer, 0, 1, OBS_SCOPE) == Err(BusErr::Refused(reason::RATE_LIMIT));
    }
    verdict(refused, m::M_SELFTEST_OBS_LOGS_RATE_OK, m::M_SELFTEST_OBS_LOGS_RATE_FAIL);
    // Insight: this node's discovery refusal counters after B's intruder burst (counts only).
    if let Ok(p) = bus::peers() {
        emit_line(&format!(
            "selftest-client: discovery counters (refused_acl={} refused_rate={} msg1_refused={})",
            p.refused_acl, p.refused_rate, p.msg1_refused
        ));
    }
}

/// The diag transfer: completion and its rate, then recovery and backpressure from the SAME
/// transfer's counter deltas (an `ok` only for a count above zero).
fn transfer(peer: u8) {
    let d = match bus::diag(peer, DIAG_BYTES) {
        Ok(d) => d,
        Err(_) => {
            emit_line(m::M_SELFTEST_QUIC_DATA_TRANSFER_FAIL);
            return;
        }
    };
    emit_line(&format!(
        "{}{} lost={} pto={} send_full={})",
        m::M_SELFTEST_QUIC_TRANSFER_STATS_RETRANSMITS,
        d.retransmits,
        d.lost,
        d.pto,
        d.send_full
    ));
    if !d.ok || d.count != DIAG_BYTES {
        emit_line(m::M_SELFTEST_QUIC_DATA_TRANSFER_FAIL);
        return;
    }
    // bits per millisecond = kbit/s.
    let kbps = u64::from(d.count) * 8_000 / u64::from(d.elapsed_us.max(1));
    emit_line(&format!("{}{} kbps={})", m::M_SELFTEST_QUIC_DATA_TRANSFER_OK_BYTES, d.count, kbps));
    if d.retransmits > 0 {
        emit_line(&format!("{}{})", m::M_SELFTEST_QUIC_RECOVERY_OK_RETRANSMITS, d.retransmits));
    }
    if d.send_full > 0 {
        emit_line(m::M_SELFTEST_QUIC_BACKPRESSURE_OK);
    }
    // The transfer ran on a bulk-class stream of the session's mux and completed.
    emit_line(m::M_SELFTEST_MUX_BULK_OK);
}

/// TRACE (forced) to B, then B's span record carrying that trace and parent, read through
/// `obs/logs` (B commits the record before it answers).
fn trace_cross_node(pace: &mut Pace, peer: u8) {
    let Ok(t) = bus::trace(peer, true, b"bundlemgrd") else {
        emit_line(m::M_SELFTEST_TRACE_CROSS_NODE_FAIL);
        return;
    };
    let head = format!("span trace={} parent={} ", t.trace, t.span);
    let tail = format!(" root={:08x}", t.root);
    let mut w = pace.window(SCAN_MS, SCAN_STEP_MS);
    let found = obs::scan_logs(peer, TRACE_SCOPE, &mut w, |msg| {
        msg.starts_with(head.as_bytes()) && msg.ends_with(tail.as_bytes())
    });
    if found == Ok(true) {
        emit_line(&format!(
            "{}{} parent={})",
            m::M_SELFTEST_TRACE_CROSS_NODE_OK_TRACE,
            t.trace,
            t.span
        ));
    } else {
        emit_line(m::M_SELFTEST_TRACE_CROSS_NODE_FAIL);
    }
}

/// After B's intruder burst: A's table counts an acl refusal and does not hold the intruder
/// (deny), and holds the pinned peer (allow).
fn acl_verdicts(pace: &mut Pace) {
    let intruder = intruder::intruder_id();
    let mut w = pace.window(ACL_WAIT_MS, ASK_STEP_MS);
    let refused = loop {
        match bus::peers() {
            Ok(p) if p.refused_acl >= 1 => break Some(p),
            _ => {}
        }
        if !w.next() {
            break None;
        }
    };
    let deny = refused.as_ref().is_some_and(|p| p.index_of(&intruder).is_none());
    verdict(deny, m::M_SELFTEST_ACL_DENY_OK, m::M_SELFTEST_ACL_DENY_FAIL);
    let table = refused.or_else(|| bus::peers().ok());
    let allow = table.is_some_and(|p| p.index_of(NODE_B_ID).is_some());
    verdict(allow, m::M_SELFTEST_ACL_ALLOW_OK, m::M_SELFTEST_ACL_ALLOW_FAIL);
}

fn node_b_steps(mut pace: Pace) {
    // The record A reads back through obs/logs.
    let appended = route_with_retry("logd")
        .ok()
        .and_then(|logd| logd_append_status_v2(&logd, OBS_SCOPE, OBS_RECORD, b"").ok());
    if appended != Some(0) {
        emit_line(m::M_SELFTEST_OBS_LOGS_RECORD_FAIL);
    }
    let Some(peer) = await_peer(&mut pace, NODE_A_ID) else {
        emit_line(m::M_SELFTEST_BUS_PEER_FAIL);
        pace.close();
        return;
    };
    // B holds no obs right on A: the answer must be the acl refusal.
    let denied = obs::logs_page(peer, 0, 1, OBS_SCOPE) == Err(BusErr::Refused(reason::ACL));
    verdict(denied, m::M_SELFTEST_OBS_SCRAPE_DENIED_OK, m::M_SELFTEST_OBS_SCRAPE_DENIED_FAIL);
    // The intruder's sockets live in a net session that binds the harness timer itself.
    pace.close();
    verdict(
        intruder::send_burst().is_ok(),
        m::M_SELFTEST_INTRUDER_SENT,
        m::M_SELFTEST_INTRUDER_FAIL,
    );
}
