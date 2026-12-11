// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Mux v2 over each established session (RFC-0060 + amendment, RFC-0128 §6, D2.12):
//! the session's one ordered transport stream carries mux frames (`mux_v2::wire`); this module
//! moves bytes transport → frames → mux and mux → frames → transport, and serves the streams
//! the peer opens. A served stream is admitted BEFORE a request byte is read
//! (`gateway::services::admit_stream`: opener parity, service name, the principal's right at
//! policyd, the obs bucket) and refused with an explicit `RST{reason}`; an admitted one
//! collects its request until the opener's FIN (≤ 1024 B; diag is a counted sink), then the
//! gateway answers, the span (if sampled) is recorded, and the stream closes. A frame the codec
//! cannot frame poisons the session (it closes); a frame it refuses resets only its stream.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: mux codec/credit in dsoftbus-core (unit + `tests/trace_ctx.rs`), admission
//!   order host-tested (`tests/gateway_admission.rs`); QEMU: `dsoftbus:mux data ok`,
//!   `obs: scrape rejected (acl|rate_limit)`
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use dsoftbus_core::mux_v2::wire::{decode_frame, encode_frame, Decoded, MAX_FRAME_BYTES};
use dsoftbus_core::mux_v2::{
    rst_reason, MuxWireEvent, PriorityClass, SendBudgetOutcome, StreamId, StreamState,
    MAX_FRAME_PAYLOAD_BYTES,
};

use crate::os::bus_loop::Bus;
use crate::os::gateway::diag::Sink;
use crate::os::gateway::services::{admit_stream, Service, MAX_REQUEST};
use crate::os::observability::{line, trace};
use crate::os::sessions::MAX_SESSIONS;
use crate::os::trace::{self as tracing, ServerSpan};
use crate::os::{admission, gateway, local_calls};

/// Streams one session serves at once (`RST{busy}` above).
pub(crate) const MAX_SERVING: usize = 16;
/// Transport bytes held unframed at most: one whole frame and the next one's start.
const RX_CAP: usize = 2 * MAX_FRAME_BYTES;
/// Encoded frames held for the transport at most before the mux is drained again.
const TX_HIGH: usize = 16 * 1024;
/// obs refusal lines per kind per boot.
const OBS_LINES: u32 = 8;

/// One stream this node serves.
pub(crate) struct Serving {
    sid: StreamId,
    pri: PriorityClass,
    service: Service,
    request: Vec<u8>,
    sink: Option<Sink>,
    span: Option<ServerSpan>,
    /// The answer not yet queued (credit), then `None` once the stream is closed.
    pending: Option<Vec<u8>>,
    answered: bool,
}

/// Every up session: frames in, new streams admitted, served streams and this node's calls
/// moved on, frames out.
pub(crate) fn pump(bus: &mut Bus, now: u64) {
    for i in 0..MAX_SESSIONS {
        if !bus.slots[i].is_up() {
            continue;
        }
        ingest(bus, i);
        accept(bus, i, now);
        serve(bus, i, now);
        local_calls::progress(bus, i, now);
        flush(bus, i);
    }
}

fn ids(ev: &MuxWireEvent) -> (StreamId, PriorityClass) {
    match ev {
        MuxWireEvent::Open { stream_id, priority, .. }
        | MuxWireEvent::OpenAck { stream_id, priority }
        | MuxWireEvent::Data { stream_id, priority, .. }
        | MuxWireEvent::WindowUpdate { stream_id, priority, .. }
        | MuxWireEvent::Rst { stream_id, priority }
        | MuxWireEvent::RstWithReason { stream_id, priority, .. }
        | MuxWireEvent::Close { stream_id, priority } => (*stream_id, *priority),
    }
}

/// Transport bytes → mux frames → the mux.
fn ingest(bus: &mut Bus, i: usize) {
    let slot = &mut bus.slots[i];
    let (Some(session), Some(mux)) = (slot.session.as_mut(), slot.mux.as_mut()) else { return };
    let mut buf = [0u8; 2048];
    loop {
        let mut read_any = false;
        while slot.rx.len() < RX_CAP && session.readable() > 0 {
            let room = (RX_CAP - slot.rx.len()).min(buf.len());
            let n = session.read(&mut buf[..room]);
            if n == 0 {
                break;
            }
            slot.rx.extend_from_slice(&buf[..n]);
            read_any = true;
        }
        let mut framed = false;
        loop {
            match decode_frame(&slot.rx) {
                Ok(Decoded::Frame { event, consumed }) => {
                    let (sid, pri) = ids(&event);
                    let is_open = matches!(event, MuxWireEvent::Open { .. });
                    let kind = frame_kind(&event);
                    let before = mux.stream_state(sid);
                    if let Err(e) = mux.ingest(event) {
                        // Insight for a red 2-VM run: which frame a stream could not take (its kind,
                        // the stream's state and the reject — never payload bytes).
                        crate::os::observability::line(&alloc::format!(
                            "dbg:dsoftbusd: mux reject sid={} frame={kind} state={before:?} err={e:?}",
                            sid.get()
                        ));
                        if is_open || mux.stream_state(sid).is_some() {
                            mux.reset_rejected(sid, pri);
                        }
                    }
                    slot.rx.drain(..consumed);
                    framed = true;
                }
                Ok(Decoded::ResetStream { stream_id, priority, consumed, .. }) => {
                    mux.reset_rejected(stream_id, priority);
                    slot.rx.drain(..consumed);
                    framed = true;
                }
                Ok(Decoded::Incomplete) => break,
                Err(_) => {
                    // The byte stream cannot be framed any more: the session closes.
                    session.close();
                    slot.rx.clear();
                    return;
                }
            }
        }
        if !(read_any || framed) || session.readable() == 0 {
            return;
        }
    }
}

/// The streams the peer opened: admitted before any byte is read, else `RST{reason}`.
fn accept(bus: &mut Bus, i: usize, now: u64) {
    let Some(peer) = bus.slots[i].peer else { return };
    // The peer opened it: the peer is the session's initiator iff this node is not.
    let opener_is_initiator = !peer.initiator;
    loop {
        let Some(acc) = bus.slots[i].mux.as_mut().and_then(|m| m.accept_stream()) else { return };
        let verdict = if bus.slots[i].serving.len() >= MAX_SERVING {
            Err((None, rst_reason::BUSY))
        } else {
            let gw = &mut bus.gw;
            admit_stream(
                acc.stream_id.get(),
                opener_is_initiator,
                acc.name.as_str(),
                |right| admission::right_allowed(&peer.id, right, peer.addr.ip),
                || gw.obs.try_take(&peer.id, now),
            )
        };
        match verdict {
            Ok(service) => {
                let span =
                    acc.context.and_then(|ctx| tracing::begin(&mut bus.gw, &ctx, &peer.id, now));
                bus.slots[i].serving.push(Serving {
                    sid: acc.stream_id,
                    pri: acc.priority,
                    service,
                    request: Vec::new(),
                    sink: (service == Service::Diag).then(Sink::new),
                    span,
                    pending: None,
                    answered: false,
                });
            }
            Err((service, reason)) => {
                if let Some(mux) = bus.slots[i].mux.as_mut() {
                    // Bytes the opener already sent are dropped UNREAD; taking them out of the
                    // mux first only gives the opener's session credit back. Then the RST is
                    // queued and the stream forgotten (its id and name free).
                    let mut sink = [0u8; 1024];
                    while mux.read(acc.stream_id, &mut sink).is_ok_and(|n| n > 0) {}
                    let _ = mux.reset_stream_with_reason(acc.stream_id, acc.priority, reason);
                    let _ = mux.release_stream(acc.stream_id);
                }
                note_refusal(bus, service, reason);
            }
        }
    }
}

fn note_refusal(bus: &mut Bus, service: Option<Service>, reason: u8) {
    if !service.is_some_and(Service::rate_limited) {
        return;
    }
    let (count, text) = match reason {
        rst_reason::ACL => (&mut bus.refusals.obs_acl, "dsoftbusd: obs: scrape rejected (acl)"),
        rst_reason::RATE_LIMIT => {
            (&mut bus.refusals.obs_rate, "dsoftbusd: obs: scrape rejected (rate_limit)")
        }
        _ => return,
    };
    *count = count.saturating_add(1);
    if *count <= OBS_LINES {
        line(text);
    }
}

/// Moves every served stream on: request bytes in, the answer when the opener's FIN arrived,
/// the stream forgotten when it ended.
fn serve(bus: &mut Bus, i: usize, now: u64) {
    let mut k = 0;
    while k < bus.slots[i].serving.len() {
        if step(bus, i, k, now) {
            k += 1;
        } else {
            bus.slots[i].serving.swap_remove(k);
        }
    }
}

/// One served stream; `false` = it ended and is forgotten.
fn step(bus: &mut Bus, i: usize, k: usize, now: u64) -> bool {
    let slot = &mut bus.slots[i];
    let Some(mux) = slot.mux.as_mut() else { return false };
    let st = &mut slot.serving[k];
    match mux.stream_state(st.sid) {
        None => return false,
        Some(StreamState::Reset) => {
            if let Some(span) = st.span.take() {
                tracing::end(span, now, false);
            }
            let _ = mux.release_stream(st.sid);
            return false;
        }
        Some(StreamState::Closed) if st.answered => {
            let _ = mux.release_stream(st.sid);
            return false;
        }
        _ => {}
    }
    let mut buf = [0u8; 2048];
    while mux.readable(st.sid) > 0 {
        let Ok(n) = mux.read(st.sid, &mut buf) else { break };
        if n == 0 {
            break;
        }
        match st.sink.as_mut() {
            Some(sink) => sink.feed(&buf[..n]),
            None if st.request.len() + n <= MAX_REQUEST => st.request.extend_from_slice(&buf[..n]),
            None => {
                // Over the request bound: the stream resets, nothing is served.
                let _ = mux.reset_stream_with_reason(st.sid, st.pri, rst_reason::PROTOCOL);
                return true;
            }
        }
    }
    let fin = matches!(mux.stream_state(st.sid), Some(StreamState::HalfClosedRemote));
    if fin && !st.answered && st.pending.is_none() {
        let answer = match st.sink {
            Some(sink) => sink.answer().to_vec(),
            None => gateway::serve(&mut bus.gw, st.service, &mut slot.pkg, &st.request),
        };
        if let Some(span) = st.span.take() {
            // Committed before the answer leaves (the opener's node reads it back).
            tracing::end(span, now, !answer.is_empty());
        }
        st.pending = Some(answer);
    }
    if let Some(answer) = st.pending.take() {
        match queue_answer(mux, st.sid, st.pri, &answer) {
            Some(rest) if !rest.is_empty() => st.pending = Some(rest),
            Some(_) => {
                let _ = mux.close_stream(st.sid, st.pri);
                st.answered = true;
                if !core::mem::replace(&mut bus.marks.mux_data, true) {
                    trace("dsoftbus:mux data ok");
                }
            }
            None => {
                let _ = mux.reset_stream_with_reason(st.sid, st.pri, rst_reason::PROTOCOL);
            }
        }
    }
    true
}

/// Queues `answer` as DATA frames as far as the credit allows: `Some(rest)`, `None` = refused.
fn queue_answer(
    mux: &mut dsoftbus_core::mux_v2::MuxHostEndpoint,
    sid: StreamId,
    pri: PriorityClass,
    answer: &[u8],
) -> Option<Vec<u8>> {
    let mut at = 0;
    while at < answer.len() {
        let n = (answer.len() - at).min(MAX_FRAME_PAYLOAD_BYTES);
        match mux.send_data(sid, pri, &answer[at..at + n]) {
            Ok(SendBudgetOutcome::Sent { .. }) => at += n,
            Ok(SendBudgetOutcome::WouldBlock { .. }) => break,
            Err(_) => return None,
        }
    }
    Some(answer[at..].to_vec())
}

/// The mux's queued frames → bytes → the transport (as far as its send buffer takes them; a
/// partial take is the transport's backpressure, counted as `send_full`).
pub(crate) fn flush(bus: &mut Bus, i: usize) {
    let slot = &mut bus.slots[i];
    let (Some(session), Some(mux)) = (slot.session.as_mut(), slot.mux.as_mut()) else { return };
    if slot.tx.len() < TX_HIGH {
        for ev in mux.drain_outbound() {
            if encode_frame(&ev, &mut slot.tx).is_err() {
                session.close();
                return;
            }
        }
    }
    if !slot.tx.is_empty() && session.send_room() > 0 {
        let n = session.write(&slot.tx);
        slot.tx.drain(..n);
    }
}

/// The kind of a mux frame, for a diagnostic line (no payload).
fn frame_kind(e: &MuxWireEvent) -> &'static str {
    match e {
        MuxWireEvent::Open { .. } => "open",
        MuxWireEvent::OpenAck { .. } => "open-ack",
        MuxWireEvent::Data { .. } => "data",
        MuxWireEvent::WindowUpdate { .. } => "window-update",
        MuxWireEvent::Rst { .. } => "rst",
        MuxWireEvent::RstWithReason { .. } => "rst-reason",
        MuxWireEvent::Close { .. } => "close",
    }
}
