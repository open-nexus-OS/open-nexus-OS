// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The local API on the loop (RFC-0128 §7; wire in `local_api`): the request handler
//! of the ServiceLoop's SERVER member. Local answers (`PEERS`, `STATS`, `LOG_PROBE`, a `PING`
//! over an up session) go out at once; a remote call moves the caller's reply capability into
//! the fixed table of 16 pending calls (`Responder::take_cap`) — the 17th gets `BUSY` — and is
//! answered when its mux stream ends (answer, RST with reason) or its session ends. A call
//! waits for a session only while one is coming (handshake ≤ 10 s, backoff ≤ 60 s, the peer's
//! TTL); it has no timer of its own and the daemon never waits for it.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: codec and table bound host-tested (`tests/local_api_contract.rs`); QEMU: the
//!   selftest's os2vm ladder
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use dsoftbus_core::discovery::DeviceId;
use dsoftbus_core::mux_v2::{
    PriorityClass, SendBudgetOutcome, StreamId, StreamName, StreamState, WindowCredit,
    DEFAULT_INITIAL_STREAM_CREDIT,
};
use dsoftbus_core::obs::{LogsPage, MetricsPage};
use dsoftbus_core::trace_ctx::TraceContext;
use dsoftbus_core::transport::Stats;
use nexus_ipc::service_loop::{Request, Responder};
use nexus_ipc::ReplyCap;

use crate::os::bus_loop::{now_ns, Bus};
use crate::os::gateway::services::{stream_name, Service};
use crate::os::gateway::{bundle, packagefs_ro as pk, samgr, statefs_rw as sf};
use crate::os::local_api::{self, op, status, LocalRequest, Remote, Reply};
use crate::os::observability::{logd_append, trace};
use crate::os::{sessions, trace as tracing};
use dsoftbus_core::diag;

/// An answer is at most this long (the largest is an obs page, 4096 B).
const MAX_ANSWER: usize = 8 * 1024;
/// Diag DATA frames carry this many bytes.
const DIAG_CHUNK: usize = 4096;
/// Priorities: requests on the control class, the diag transfer on a bulk class.
const PRI_CONTROL: u8 = 1;
const PRI_BULK: u8 = 6;

/// What a pending call does.
enum Work {
    Remote { remote: Remote, request: Vec<u8> },
    Trace { request: Vec<u8>, ctx: TraceContext },
    Diag { total: u32, started: u64, base: Stats },
    Ping,
}

/// One call answered later.
pub(crate) struct Call {
    cap: ReplyCap,
    op: u8,
    peer: DeviceId,
    work: Work,
    /// `(slot, stream, priority)` once the stream is open.
    stream: Option<(usize, StreamId, PriorityClass)>,
    /// Stream bytes sent so far (request, or diag header + pattern); `fin` once closed.
    sent: u32,
    fin: bool,
    answer: Vec<u8>,
}

/// One frame of the SERVER endpoint.
pub(crate) fn on_request(bus: &mut Bus, request: &Request<'_>, responder: &mut Responder<'_>) {
    let frame = request.frame;
    let now = now_ns();
    let req = match local_api::decode(frame) {
        Ok(req) => req,
        Err(st) => {
            let _ = responder.reply(&Reply::new(local_api::op_of(frame), st).finish());
            return;
        }
    };
    let opc = local_api::op_of(frame);
    let work = match req {
        LocalRequest::Peers => return answer_now(responder, peers(bus, now)),
        LocalRequest::Stats => return answer_now(responder, stats(bus)),
        LocalRequest::LogProbe => {
            let ok = logd_append(b"dsoftbusd", b"core service log probe: dsoftbusd");
            let st = if ok { status::OK } else { status::FAIL };
            return answer_now(responder, Reply::new(op::LOG_PROBE, st));
        }
        LocalRequest::Call { peer, remote, frame } => {
            if remote == Remote::Statefs && !statefs_frame_ok(frame) {
                return answer_now(responder, Reply::new(opc, status::MALFORMED));
            }
            (peer, Work::Remote { remote, request: frame.to_vec() })
        }
        LocalRequest::Diag { peer, bytes } => {
            (peer, Work::Diag { total: bytes, started: 0, base: Stats::default() })
        }
        LocalRequest::Ping { peer } => (peer, Work::Ping),
        LocalRequest::Trace { peer, forced, name } => {
            let Some(own) = bus.me.as_ref().map(|m| *m.id()) else {
                return answer_now(responder, Reply::new(opc, status::FAIL));
            };
            let ctx = tracing::edge(&mut bus.gw, &own, forced);
            (peer, Work::Trace { request: name.to_vec(), ctx })
        }
    };
    let (index, work) = work;
    let Some(peer) = peer_at(bus, index, now) else {
        return answer_now(responder, Reply::new(opc, status::NO_PEER));
    };
    // Nobody to answer later: a caller that moved no reply capability gets nothing.
    let Some(cap) = responder.take_cap() else { return };
    let call =
        Call { cap, op: opc, peer, work, stream: None, sent: 0, fin: false, answer: Vec::new() };
    let idx = match bus.calls.insert(call) {
        Ok(idx) => idx,
        Err(call) => {
            let _ = call.cap.reply_and_close(&Reply::new(call.op, status::BUSY).finish());
            return;
        }
    };
    if sessions::ensure(bus, &peer, now) {
        if let Some(slot) = sessions::slot_of(bus, &peer) {
            begin(bus, idx, slot, now);
        }
    }
}

fn answer_now(responder: &mut Responder<'_>, reply: Reply) {
    let _ = responder.reply(&reply.finish());
}

/// The statefs frame is one the remote guard can match an answer to (op and size).
fn statefs_frame_ok(frame: &[u8]) -> bool {
    frame.len() <= sf::RS_MAX_FRAME_LEN && sf::op_from_frame(frame).is_some()
}

/// The `index`-th live admitted peer (the order of `PEERS`).
fn peer_at(bus: &Bus, index: u8, now: u64) -> Option<DeviceId> {
    bus.disc.as_ref()?.peers(now).nth(index as usize).map(|p| p.id)
}

/// `PEERS`: the refusal counters and every live admitted peer.
fn peers(bus: &Bus, now: u64) -> Reply {
    let mut reply = Reply::new(op::PEERS, status::OK)
        .u32(bus.refusals.acl)
        .u32(bus.refusals.rate)
        .u32(bus.refusals.msg1);
    let Some(disc) = bus.disc.as_ref() else { return reply.u8(0) };
    let list: Vec<_> = disc.peers(now).copied().collect();
    reply = reply.u8(list.len() as u8);
    for p in &list {
        let up = sessions::slot_of(bus, &p.id).is_some_and(|i| bus.slots[i].is_up());
        let flags =
            u8::from(up) | u8::from(p.authenticated) << 1 | u8::from(disc.initiates_to(&p.id)) << 2;
        reply = reply.bytes(p.id.as_bytes()).bytes(&p.addr.ip).u16(p.addr.port).u8(flags);
    }
    reply
}

/// `STATS`: one `bus stats` line per live session, the sums in the answer.
fn stats(bus: &Bus) -> Reply {
    let live = sessions::live(bus);
    let mut sum = Stats::default();
    for s in bus.slots.iter().filter_map(|s| s.session.as_ref()).filter(|s| !s.is_closed()) {
        let st = s.stats();
        sessions::stats_line(live, &st);
        sum.retransmits += st.retransmits;
        sum.lost += st.lost;
        sum.pto += st.pto;
        sum.send_full += st.send_full;
        sum.rejected += st.rejected;
    }
    Reply::new(op::STATS, status::OK)
        .u8(live as u8)
        .u32(sat(sum.retransmits))
        .u32(sat(sum.lost))
        .u32(sat(sum.pto))
        .u32(sat(sum.send_full))
        .u32(sat(sum.rejected))
}

fn sat(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// The session with the call's peer came up: open its stream (or answer a ping).
fn begin(bus: &mut Bus, idx: usize, slot: usize, now: u64) {
    let Some(stats) = bus.slots[slot].session.as_ref().map(|s| s.stats()) else { return };
    let own = bus.me.as_ref().map(|m| *m.id());
    let Some(call) = bus.calls.get_mut(idx) else { return };
    let service = match &mut call.work {
        Work::Ping => {
            let reply = Reply::new(call.op, status::OK)
                .u32(sat(stats.srtt_ns / 1000))
                .u32(sat(stats.min_rtt_ns / 1000));
            return finish(bus, idx, reply);
        }
        Work::Diag { started, base, .. } => {
            *started = now;
            *base = stats;
            Service::Diag
        }
        Work::Trace { .. } => Service::Samgr,
        Work::Remote { remote, .. } => remote_service(*remote),
    };
    let ctx = match (&call.work, own) {
        (Work::Trace { ctx, .. }, _) => Some(*ctx),
        (Work::Remote { .. }, Some(own)) => Some(tracing::edge(&mut bus.gw, &own, false)),
        _ => None,
    };
    let call_op = call.op;
    let pri = if service == Service::Diag { PRI_BULK } else { PRI_CONTROL };
    bus.call_seq = bus.call_seq.wrapping_add(1);
    let name = stream_name(service, bus.call_seq);
    let s = &mut bus.slots[slot];
    let credit = WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT);
    let opened = match (s.next_stream_id(), PriorityClass::new(pri), StreamName::new(name)) {
        (Some(sid), Some(pri), Ok(name)) => s
            .mux
            .as_mut()
            .is_some_and(|m| m.open_stream_with_context(sid, pri, name, credit, ctx).is_ok())
            .then_some((sid, pri)),
        _ => None,
    };
    match (opened, bus.calls.get_mut(idx)) {
        (Some((sid, pri)), Some(call)) => call.stream = Some((slot, sid, pri)),
        _ => finish(bus, idx, Reply::new(call_op, status::FAIL)),
    }
}

fn remote_service(remote: Remote) -> Service {
    match remote {
        Remote::Resolve => Service::Samgr,
        Remote::BundleList => Service::Bundle,
        Remote::Pkgfs => Service::Pkgfs,
        Remote::Statefs => Service::Statefs,
        Remote::ObsLogs => Service::ObsLogs,
        Remote::ObsMetrics => Service::ObsMetrics,
    }
}

/// Moves every open call of slot `slot` on: request bytes out (diag: as credit allows), answer
/// bytes in, completion on the stream's end.
pub(crate) fn progress(bus: &mut Bus, slot: usize, now: u64) {
    let open = bus.calls.indices(|c| c.stream.is_some_and(|(s, _, _)| s == slot));
    for idx in open.into_iter().flatten() {
        send(bus, idx);
        receive(bus, idx, now);
    }
}

fn send(bus: &mut Bus, idx: usize) {
    let Some(call) = bus.calls.get_mut(idx) else { return };
    let Some((slot, sid, pri)) = call.stream else { return };
    let Some(mux) = bus.slots[slot].mux.as_mut() else { return };
    if call.fin {
        return;
    }
    match &call.work {
        Work::Remote { request, .. } | Work::Trace { request, .. } => {
            if call.sent == 0 && !request.is_empty() {
                match mux.send_data(sid, pri, request) {
                    Ok(SendBudgetOutcome::Sent { .. }) => call.sent = request.len() as u32,
                    Ok(SendBudgetOutcome::WouldBlock { .. }) => return,
                    Err(_) => call.fin = true,
                }
            }
        }
        Work::Diag { total, .. } => {
            // `count:u32le`, then the pattern; the mux's credit (the 64 KiB session pool, given
            // back as the sink reads) bounds what is queued — WouldBlock ends this turn.
            let end = total.saturating_add(4);
            let header = total.to_le_bytes();
            let mut chunk = [0u8; DIAG_CHUNK];
            while call.sent < end {
                let n = ((end - call.sent) as usize).min(DIAG_CHUNK);
                for (k, b) in chunk[..n].iter_mut().enumerate() {
                    let at = call.sent + k as u32;
                    *b = match header.get(at as usize) {
                        Some(h) => *h,
                        None => diag::pattern_byte(at - 4),
                    };
                }
                match mux.send_data(sid, pri, &chunk[..n]) {
                    Ok(SendBudgetOutcome::Sent { .. }) => call.sent += n as u32,
                    Ok(SendBudgetOutcome::WouldBlock { .. }) => return,
                    Err(_) => break,
                }
            }
        }
        Work::Ping => return,
    }
    let _ = mux.close_stream(sid, pri);
    call.fin = true;
}

fn receive(bus: &mut Bus, idx: usize, now: u64) {
    let Some(call) = bus.calls.get_mut(idx) else { return };
    let Some((slot, sid, _)) = call.stream else { return };
    let cur = bus.slots[slot].session.as_ref().map(|s| s.stats()).unwrap_or_default();
    let Some(mux) = bus.slots[slot].mux.as_mut() else { return };
    let mut buf = [0u8; 1024];
    while mux.readable(sid) > 0 {
        let Ok(n) = mux.read(sid, &mut buf) else { break };
        if n == 0 || call.answer.len() + n > MAX_ANSWER {
            break;
        }
        call.answer.extend_from_slice(&buf[..n]);
    }
    let state = mux.stream_state(sid);
    let reply = match state {
        Some(StreamState::Closed) if mux.readable(sid) == 0 => complete(call, now, &cur),
        Some(StreamState::Reset) => match mux.reset_reason(sid) {
            Some(reason) => Reply::refused(call.op, reason),
            None => Reply::new(call.op, status::FAIL),
        },
        None => Reply::new(call.op, status::FAIL),
        _ if call.answer.len() >= MAX_ANSWER => Reply::new(call.op, status::FAIL),
        _ => return,
    };
    if reply.is_fail() {
        // Insight for a red 2-VM run: why a local call failed (op, stream state, answer size
        // and head — the head is the inner service's magic/op/status, never payload data).
        let head = &call.answer[..call.answer.len().min(6)];
        crate::os::observability::line(&alloc::format!(
            "dbg:dsoftbusd: call fail op={} state={:?} answer={} head={:?}",
            call.op,
            state,
            call.answer.len(),
            head
        ));
    }
    finish(bus, idx, reply);
}

/// The answer of a stream that ended cleanly, decoded for the local caller (`cur`: the
/// session's transport stats now).
fn complete(call: &Call, now: u64, cur: &Stats) -> Reply {
    let a = call.answer.as_slice();
    let fail = Reply::new(call.op, status::FAIL);
    match &call.work {
        Work::Remote { remote: Remote::Resolve, .. } => match samgr::answer_status(a) {
            Some(st) => Reply::new(call.op, status::OK).u8(st),
            None => fail,
        },
        Work::Remote { remote: Remote::BundleList, .. } => match bundle::answer(a) {
            Some((0, count)) => Reply::new(call.op, status::OK).u16(count),
            _ => fail,
        },
        Work::Remote { remote: Remote::Pkgfs, request } => {
            let shaped = a.len() >= 5
                && a[..3] == [pk::PK_MAGIC0, pk::PK_MAGIC1, pk::PK_VERSION]
                && Some(&(a[3] & 0x7f)) == request.get(3);
            if shaped {
                Reply::new(call.op, status::OK).sized(a)
            } else {
                fail
            }
        }
        Work::Remote { remote: Remote::Statefs, request } => {
            let (op_, nonce) = (sf::op_from_frame(request), sf::request_nonce_from_frame(request));
            match op_ {
                Some(o) if sf::validate_response_shape(o, nonce, a).is_ok() => {
                    Reply::new(call.op, status::OK).sized(a)
                }
                _ => fail,
            }
        }
        Work::Remote { remote: Remote::ObsLogs, .. } if LogsPage::decode(a).is_ok() => {
            Reply::new(call.op, status::OK).sized(a)
        }
        Work::Remote { remote: Remote::ObsMetrics, .. } if MetricsPage::decode(a).is_ok() => {
            Reply::new(call.op, status::OK).sized(a)
        }
        Work::Remote { .. } => fail,
        Work::Trace { ctx, .. } => match samgr::answer_status(a) {
            Some(st) => Reply::new(call.op, status::OK)
                .u8(st)
                .u32(ctx.root_node)
                .u64(ctx.trace.0)
                .u64(ctx.parent_span.0),
            None => fail,
        },
        Work::Diag { started, base, .. } => match diag::decode_answer(a) {
            Some((count, ok)) => {
                // The transport stats of the transfer: the session's counters since it began.
                Reply::new(call.op, status::OK)
                    .u32(count)
                    .u8(u8::from(ok))
                    .u32(sat(now.saturating_sub(*started) / 1000))
                    .u32(sat(cur.retransmits.saturating_sub(base.retransmits)))
                    .u32(sat(cur.lost.saturating_sub(base.lost)))
                    .u32(sat(cur.pto.saturating_sub(base.pto)))
                    .u32(sat(cur.send_full.saturating_sub(base.send_full)))
            }
            None => fail,
        },
        Work::Ping => fail,
    }
}

/// Answers call `idx` and forgets its stream.
fn finish(bus: &mut Bus, idx: usize, reply: Reply) {
    let Some(call) = bus.calls.take(idx) else { return };
    if let Some((slot, sid, pri)) = call.stream {
        if let Some(mux) = bus.slots[slot].mux.as_mut() {
            if !matches!(
                mux.stream_state(sid),
                Some(StreamState::Closed | StreamState::Reset) | None
            ) {
                let _ = mux.reset_stream(sid, pri);
            }
            let _ = mux.release_stream(sid);
        }
    }
    let bytes = reply.finish();
    if bytes.get(4) == Some(&status::OK) && !core::mem::replace(&mut bus.marks.mux_data, true) {
        trace("dsoftbus:mux data ok");
    }
    let _ = call.cap.reply_and_close(&bytes);
}

/// Every call bound to slot `slot` fails (its session ended).
pub(crate) fn fail_slot(bus: &mut Bus, slot: usize) {
    let bound = bus.calls.indices(|c| c.stream.is_some_and(|(s, _, _)| s == slot));
    for idx in bound.into_iter().flatten() {
        if let Some(call) = bus.calls.get_mut(idx) {
            // The slot is going: do not touch its mux on the way out.
            call.stream = None;
            let reply = Reply::new(call.op, status::FAIL);
            finish(bus, idx, reply);
        }
    }
}

/// Every call still waiting for a session with `peer` fails (its dial failed or it expired).
pub(crate) fn fail_waiting(bus: &mut Bus, peer: &DeviceId) {
    let waiting = bus.calls.indices(|c| c.stream.is_none() && c.peer == *peer);
    for idx in waiting.into_iter().flatten() {
        if let Some(call) = bus.calls.get_mut(idx) {
            let reply = Reply::new(call.op, status::FAIL);
            finish(bus, idx, reply);
        }
    }
}

/// The session in slot `slot` came up: start every call waiting for its peer.
pub(crate) fn on_session_up(bus: &mut Bus, slot: usize, now: u64) {
    let Some(peer) = bus.slots[slot].peer.map(|p| p.id) else { return };
    let waiting = bus.calls.indices(|c| c.stream.is_none() && c.peer == peer);
    for idx in waiting.into_iter().flatten() {
        begin(bus, idx, slot, now);
    }
}
