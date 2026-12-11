// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's lines and its legs to metricsd and logd, all on DECLARED slots
//! (TASK-0324 P4; RFC-0128 D2.21/D2.22): counters, server-side spans (`OP_SPAN_START/END`), the
//! `OP_SNAPSHOT` read for the obs/metrics deputy, logd APPEND (probe, trace record, audit) and
//! logd QUERY v2 for the obs/logs deputy. Each is ONE nonce-matched exchange on the CAP_MOVE
//! reply inbox: the service's answer or its death ends it, no clock.
//! SECURITY: lines carry ids, counts, times and labels — never keys or payload bytes.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU (`dsoftbusd: bus stats`, `SELFTEST: obs metrics read ok`, the logd probe)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use nexus_metrics::snapshot::{
    decode_snapshot_response, encode_snapshot_request, SnapshotPage, OP_SNAPSHOT,
};
use nexus_metrics::{
    decode_status_response, encode_counter_inc, encode_span_end, encode_span_start, BoundedFields,
    MetricName, SpanId, SpanName, TraceId, OP_COUNTER_INC, OP_SPAN_END, OP_SPAN_START,
};
use nexus_service_topology::slots::dsoftbusd as topo;

static METRICS_NONCE: AtomicU32 = AtomicU32::new(1);
static LOGD_NONCE: AtomicU64 = AtomicU64::new(1);

const LABELS: &[u8] = b"svc=dsoftbusd\n";

/// A line that always reaches the UART (refusals, failures, the bus stats).
pub(crate) fn line(text: &str) {
    let _ = nexus_abi::debug_println(text);
}

/// A routine line (folds in an interactive boot, raw in a proof boot).
pub(crate) fn trace(text: &str) {
    let _ = nexus_abi::trace_line(text);
}

fn metrics_call(op: u8, nonce: u32, frame: &[u8]) -> Option<u8> {
    let mut buf = [0u8; 64];
    nexus_ipc::exchange::call_matching(topo::METRICSD.send, topo::REPLY, frame, &mut buf, |rsp| {
        decode_status_response(rsp, op, nonce).ok()
    })
    .ok()
}

/// `name += 1` (best effort: a refused counter changes nothing the bus decides).
pub(crate) fn counter(name: &str) {
    let nonce = METRICS_NONCE.fetch_add(1, Ordering::Relaxed);
    let (Ok(n), Ok(l)) = (MetricName::new(name.as_bytes()), BoundedFields::labels(LABELS)) else {
        return;
    };
    if let Ok(frame) = encode_counter_inc(nonce, n, l, 1) {
        let _ = metrics_call(OP_COUNTER_INC, nonce, &frame);
    }
}

/// A server-side span's start (D2.21); `false` = metricsd refused it (the span is skipped).
pub(crate) fn span_start(span: u64, trace: u64, parent: u64, now_ns: u64, attrs: &[u8]) -> bool {
    let nonce = METRICS_NONCE.fetch_add(1, Ordering::Relaxed);
    let (Ok(name), Ok(attrs)) = (SpanName::new(b"dsoftbusd.serve"), BoundedFields::attrs(attrs))
    else {
        return false;
    };
    let Ok(frame) =
        encode_span_start(nonce, SpanId(span), TraceId(trace), SpanId(parent), now_ns, name, attrs)
    else {
        return false;
    };
    metrics_call(OP_SPAN_START, nonce, &frame) == Some(nexus_metrics::STATUS_OK)
}

/// The span's end; metricsd exports it to logd.
pub(crate) fn span_end(span: u64, now_ns: u64, status: u8) {
    let nonce = METRICS_NONCE.fetch_add(1, Ordering::Relaxed);
    let Ok(attrs) = BoundedFields::attrs(b"") else { return };
    if let Ok(frame) = encode_span_end(nonce, SpanId(span), now_ns, status, attrs) {
        let _ = metrics_call(OP_SPAN_END, nonce, &frame);
    }
}

/// One `OP_SNAPSHOT` page (the obs/metrics deputy); `None` = metricsd did not answer.
pub(crate) fn metrics_snapshot(cursor: u32, max: u8) -> Option<SnapshotPage> {
    let nonce = METRICS_NONCE.fetch_add(1, Ordering::Relaxed);
    let frame = encode_snapshot_request(nonce, cursor, max).ok()?;
    let mut buf = alloc::vec![0u8; nexus_metrics::snapshot::SNAPSHOT_PAGE_MAX];
    nexus_ipc::exchange::call_matching(topo::METRICSD.send, topo::REPLY, &frame, &mut buf, |rsp| {
        (rsp.get(3) == Some(&(OP_SNAPSHOT | 0x80)))
            .then(|| decode_snapshot_response(rsp, nonce).ok())
            .flatten()
    })
    .ok()
}

/// logd APPEND v2 on the declared leg; `true` = logd stored it.
pub(crate) fn logd_append(scope: &[u8], msg: &[u8]) -> bool {
    const LEVEL_INFO: u8 = 2;
    use nexus_ipc::logd_wire::{MAGIC0, MAGIC1, OP_APPEND, STATUS_OK, VERSION_V2};
    if scope.is_empty() || scope.len() > 64 || msg.is_empty() || msg.len() > 256 {
        return false;
    }
    let nonce = LOGD_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut frame = Vec::with_capacity(18 + scope.len() + msg.len());
    frame.extend_from_slice(&[MAGIC0, MAGIC1, VERSION_V2, OP_APPEND]);
    frame.extend_from_slice(&nonce.to_le_bytes());
    frame.push(LEVEL_INFO);
    frame.push(scope.len() as u8);
    frame.extend_from_slice(&(msg.len() as u16).to_le_bytes());
    frame.extend_from_slice(&0u16.to_le_bytes());
    frame.extend_from_slice(scope);
    frame.extend_from_slice(msg);
    let mut buf = [0u8; 64];
    nexus_ipc::exchange::call_matching(topo::LOGD.send, topo::REPLY, &frame, &mut buf, |rsp| {
        if rsp.get(3) != Some(&(OP_APPEND | 0x80)) {
            return None;
        }
        let (status, got) = nexus_ipc::logd_wire::parse_append_response_v2_prefix(rsp).ok()?;
        (got == nonce).then_some(status == STATUS_OK)
    })
    .unwrap_or(false)
}

/// logd QUERY v2 (RAM journal) from `since_nsec`, at most `max` records: the answer frame
/// (≤ 512 B, logd's bounded page) or `None`.
pub(crate) fn logd_query(since_nsec: u64, max: u16) -> Option<Vec<u8>> {
    use nexus_ipc::logd_wire::{MAGIC0, MAGIC1, OP_QUERY, VERSION_V2};
    let nonce = LOGD_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut frame = Vec::with_capacity(22);
    frame.extend_from_slice(&[MAGIC0, MAGIC1, VERSION_V2, OP_QUERY]);
    frame.extend_from_slice(&nonce.to_le_bytes());
    frame.extend_from_slice(&since_nsec.to_le_bytes());
    frame.extend_from_slice(&max.to_le_bytes());
    let mut buf = [0u8; 600];
    nexus_ipc::exchange::call_matching(topo::LOGD.send, topo::REPLY, &frame, &mut buf, |rsp| {
        let got = nexus_ipc::logd_wire::extract_nonce_v2(rsp)?;
        (got == nonce && rsp.get(3) == Some(&(OP_QUERY | 0x80))).then(|| rsp.to_vec())
    })
    .ok()
}
