// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: metricsd os-lite runtime backend and bounded request handling
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker proofs via selftest-client
//! ADR: docs/rfcs/RFC-0024-observability-v2-metrics-tracing-contract-v1.md
//!
//! INVARIANTS:
//! - `sender_service_id` is the sole identity source for policy/bounds decisions
//! - All reject classes emit deterministic markers once
//! - Export to logd happens via nexus-log sink-logd (bounded, best-effort)
//! - `OP_SNAPSHOT` (RFC-0128 D2.22) is read-only and answered only to the declared readers
//!   (dsoftbusd, selftest-client); every other sender gets `STATUS_DENIED`

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nexus_abi::nsec;
use nexus_ipc::route::{self, NonceMismatchBudget, RouteRetryOutcome};
use nexus_ipc::service_loop::{self, Responder, ServiceLoop};
use nexus_ipc::KernelServer;
use nexus_metrics::snapshot::{
    decode_snapshot_request, encode_snapshot_response, OP_SNAPSHOT,
    STATUS_DENIED as SNAPSHOT_STATUS_DENIED,
};
use nexus_metrics::{
    decode_request, encode_status_response, DecodeError, Request, OP_COUNTER_INC, OP_GAUGE_SET,
    OP_HIST_OBSERVE, OP_PING, OP_SPAN_END, OP_SPAN_START, STATUS_INVALID_ARGS, STATUS_NOT_FOUND,
    STATUS_OK, STATUS_OVER_LIMIT, STATUS_RATE_LIMITED,
};

use crate::{RateLimiter, Registry, RejectReason, RuntimeLimits, SpanStartArgs};

mod kernel_memory;
mod retention;
use retention::RetentionSink;

/// Result type for metricsd service loop.
pub type MetricsResult<T> = Result<T, MetricsError>;

// metricsd's capability slots are declared by the topology and pinned there by init
// (TASK-0324 P4f-4).
use nexus_service_topology::slots::metricsd as declared;
use nexus_service_topology::SlotPair;

/// Errors surfaced by the metricsd os-lite backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "metricsd errors must be handled"]
pub enum MetricsError {
    Ipc,
}

/// Ready notifier invoked by init glue once service bootstrap is complete.
pub struct ReadyNotifier(Box<dyn FnOnce() + Send>);

impl ReadyNotifier {
    pub fn new<F>(func: F) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self(Box::new(func))
    }

    pub fn notify(self) {
        (self.0)();
    }
}

/// Main metricsd runtime loop.
pub fn service_main_loop(notifier: ReadyNotifier) -> MetricsResult<()> {
    let server = match route_metricsd_blocking() {
        Some(server) => server,
        None => return Err(MetricsError::Ipc),
    };
    nexus_log::configure_sink_logd(declared::LOGD.send);
    notifier.notify();
    let _ = nexus_service_entry::ready("metricsd: ready");

    let limits = load_runtime_limits();
    let mut state = State {
        registry: Registry::new_with_limits(limits),
        limiter: RateLimiter::new_with_limits(limits),
        retention: RetentionSink::new(limits),
        reject_invalid_args_emitted: false,
        reject_over_limit_emitted: false,
        reject_rate_limited_emitted: false,
        saw_drop_capless: false,
        fallback_now: 0,
    };

    nexus_abi::service_verdict_flush("metricsd");
    kernel_memory::record(&mut state.registry);
    // The loop serves the routed (or declared fallback) pair; no answer is cap-less.
    let (recv_slot, send_slot) = server.slots();
    ServiceLoop::new("metricsd", SlotPair::new(send_slot, recv_slot), on_request).run(&mut state)
}

/// What the loop's request handler works on.
struct State {
    registry: Registry,
    limiter: RateLimiter,
    retention: RetentionSink,
    reject_invalid_args_emitted: bool,
    reject_over_limit_emitted: bool,
    reject_rate_limited_emitted: bool,
    saw_drop_capless: bool,
    fallback_now: u64,
}

fn on_request(
    state: &mut State,
    request: &service_loop::Request<'_>,
    responder: &mut Responder<'_>,
) {
    // RFC-0128 D2.22: the one read op, answered before the mutating ops' budget applies.
    if request.frame.get(3) == Some(&OP_SNAPSHOT) {
        let rsp = snapshot_answer(&state.registry, request.sender_service_id, request.frame);
        let _ = responder.reply(&rsp);
        return;
    }
    let now = match nsec() {
        Ok(v) => v,
        Err(_) => {
            state.fallback_now = state.fallback_now.saturating_add(1);
            state.fallback_now
        }
    };
    let (rsp, reject_status) = handle_frame(
        &mut state.registry,
        &mut state.limiter,
        &mut state.retention,
        request.sender_service_id,
        now,
        request.frame,
    );
    match reject_status {
        Some(STATUS_INVALID_ARGS) if !state.reject_invalid_args_emitted => {
            emit_line("metricsd: reject invalid_args");
            state.reject_invalid_args_emitted = true;
        }
        Some(STATUS_OVER_LIMIT) if !state.reject_over_limit_emitted => {
            emit_line("metricsd: reject over_limit");
            state.reject_over_limit_emitted = true;
        }
        Some(STATUS_RATE_LIMITED) if !state.reject_rate_limited_emitted => {
            emit_line("metricsd: reject rate_limited");
            state.reject_rate_limited_emitted = true;
        }
        _ => {}
    }
    if !responder.reply(&rsp) && !state.saw_drop_capless {
        // No moved cap: the update is recorded above and the response is dropped
        // (TASK-0054C P2-e, the rule logd adopted in P2-c). This was a BLOCKING send on
        // metricsd's own response endpoint, which nothing in the tree reads — bundlemgrd's
        // fire-and-forget counters are the only cap-less senders and they never look at an
        // answer. The acks piled up in that 8-deep queue and the next one would have blocked
        // metricsd for good: the 0049B wedge class, armed and waiting in the metrics sink.
        emit_line("metricsd: drop reply (no cap moved)");
        state.saw_drop_capless = true;
    }
}

fn handle_frame(
    registry: &mut Registry,
    limiter: &mut RateLimiter,
    retention: &mut RetentionSink,
    sender_service_id: u64,
    now_ns: u64,
    frame: &[u8],
) -> (Vec<u8>, Option<u8>) {
    let op = frame.get(3).copied().unwrap_or(0);
    let decoded = match decode_request(frame) {
        Ok(req) => req,
        Err(DecodeError::Malformed) => {
            return (encode_status_response(op, 0, STATUS_INVALID_ARGS), Some(STATUS_INVALID_ARGS))
        }
        Err(DecodeError::OverLimit) => {
            return (encode_status_response(op, 0, STATUS_OVER_LIMIT), Some(STATUS_OVER_LIMIT))
        }
        Err(DecodeError::Unsupported) => {
            return (encode_status_response(op, 0, STATUS_INVALID_ARGS), Some(STATUS_INVALID_ARGS))
        }
    };

    // Budget all mutating operations except ping.
    if !matches!(decoded, Request::Ping { .. }) && limiter.is_limited(sender_service_id, now_ns) {
        let (op, nonce) = req_op_nonce(decoded);
        return (encode_status_response(op, nonce, STATUS_RATE_LIMITED), Some(STATUS_RATE_LIMITED));
    }

    match decoded {
        Request::CounterInc { nonce, name, labels, delta } => {
            let result = registry.counter_inc(sender_service_id, name, labels, delta);
            match result {
                Ok(value) => {
                    if crate::snapshot_due(value.saturating_sub(delta), value) {
                        log_counter_snapshot(name, value);
                    }
                    retention.record_metric(
                        sender_service_id,
                        metric_counter_record(name, value).as_str(),
                    );
                    (encode_status_response(OP_COUNTER_INC, nonce, STATUS_OK), None)
                }
                Err(reject) => reject_rsp(OP_COUNTER_INC, nonce, reject),
            }
        }
        Request::GaugeSet { nonce, name, labels, value } => {
            let result = registry.gauge_set(sender_service_id, name, labels, value);
            match result {
                Ok(current) => {
                    log_gauge_snapshot(name, current);
                    retention.record_metric(
                        sender_service_id,
                        metric_gauge_record(name, current).as_str(),
                    );
                    (encode_status_response(OP_GAUGE_SET, nonce, STATUS_OK), None)
                }
                Err(reject) => reject_rsp(OP_GAUGE_SET, nonce, reject),
            }
        }
        Request::HistObserve { nonce, name, labels, value } => {
            let result = registry.hist_observe(sender_service_id, name, labels, value);
            match result {
                Ok((count, sum)) => {
                    if crate::snapshot_due(count.saturating_sub(1), count) {
                        log_hist_snapshot(name, count, sum);
                    }
                    retention.record_metric(
                        sender_service_id,
                        metric_hist_record(name, count, sum).as_str(),
                    );
                    (encode_status_response(OP_HIST_OBSERVE, nonce, STATUS_OK), None)
                }
                Err(reject) => reject_rsp(OP_HIST_OBSERVE, nonce, reject),
            }
        }
        Request::SpanStart { nonce, span_id, trace_id, parent_span_id, start_ns, name, attrs } => {
            let result = registry.span_start(SpanStartArgs {
                sender_service_id,
                span_id: span_id.0,
                trace_id: trace_id.0,
                parent_span_id: parent_span_id.0,
                start_ns,
                name,
                attrs,
            });
            match result {
                Ok(()) => (encode_status_response(OP_SPAN_START, nonce, STATUS_OK), None),
                Err(reject) => reject_rsp(OP_SPAN_START, nonce, reject),
            }
        }
        Request::SpanEnd { nonce, span_id, end_ns, status, attrs } => {
            let result = registry.span_end(sender_service_id, span_id.0, end_ns, status, attrs);
            match result {
                Ok(ended) => {
                    log_span_end(
                        &ended.name,
                        ended.parent_span_id,
                        ended.duration_ns,
                        ended.status,
                        &ended.start_attrs,
                        &ended.end_attrs,
                    );
                    retention.record_span(
                        sender_service_id,
                        span_end_record(
                            &ended.name,
                            ended.parent_span_id,
                            ended.duration_ns,
                            ended.status,
                            &ended.start_attrs,
                            &ended.end_attrs,
                        )
                        .as_str(),
                    );
                    (encode_status_response(OP_SPAN_END, nonce, STATUS_OK), None)
                }
                Err(reject) => reject_rsp(OP_SPAN_END, nonce, reject),
            }
        }
        Request::Ping { nonce } => (encode_status_response(OP_PING, nonce, STATUS_OK), None),
    }
}

/// `OP_SNAPSHOT`: a bounded read-only page for a declared reader (the bus's obs deputy and the
/// selftest); every other sender is refused before the registry is read.
fn snapshot_answer(registry: &Registry, sender_service_id: u64, frame: &[u8]) -> Vec<u8> {
    let refuse = |nonce, status| {
        encode_snapshot_response(nonce, status, 0, &[]).unwrap_or_else(|_| Vec::new())
    };
    let req = match decode_snapshot_request(frame) {
        Ok(req) => req,
        Err(DecodeError::OverLimit) => return refuse(0, STATUS_OVER_LIMIT),
        Err(_) => return refuse(0, STATUS_INVALID_ARGS),
    };
    let reader = sender_service_id == nexus_abi::service_id_from_name(b"dsoftbusd")
        || sender_service_id == nexus_abi::service_id_from_name(b"selftest-client");
    if !reader {
        return refuse(req.nonce, SNAPSHOT_STATUS_DENIED);
    }
    let (next, page) = registry.snapshot_page(req.cursor, req.max);
    encode_snapshot_response(req.nonce, STATUS_OK, next, &page)
        .unwrap_or_else(|_| refuse(req.nonce, STATUS_OVER_LIMIT))
}

fn req_op_nonce(req: Request<'_>) -> (u8, u32) {
    match req {
        Request::CounterInc { nonce, .. } => (OP_COUNTER_INC, nonce),
        Request::GaugeSet { nonce, .. } => (OP_GAUGE_SET, nonce),
        Request::HistObserve { nonce, .. } => (OP_HIST_OBSERVE, nonce),
        Request::SpanStart { nonce, .. } => (OP_SPAN_START, nonce),
        Request::SpanEnd { nonce, .. } => (OP_SPAN_END, nonce),
        Request::Ping { nonce } => (OP_PING, nonce),
    }
}

fn reject_rsp(op: u8, nonce: u32, reject: RejectReason) -> (Vec<u8>, Option<u8>) {
    let status = match reject {
        RejectReason::InvalidArgs => STATUS_INVALID_ARGS,
        RejectReason::OverLimit => STATUS_OVER_LIMIT,
        RejectReason::RateLimited => STATUS_RATE_LIMITED,
        RejectReason::NotFound => STATUS_NOT_FOUND,
    };
    (encode_status_response(op, nonce, status), Some(status))
}

fn route_metricsd_blocking() -> Option<KernelServer> {
    if let Some((send_slot, recv_slot)) = route_blocking(b"metricsd") {
        return KernelServer::new_with_slots(recv_slot, send_slot).ok();
    }
    // Routing budget expired (slow boots — e.g. the virgl GPU bringup delays
    // init's wiring past the 2s budget). Fall back to the declared server slots.
    emit_line("metricsd: route fallback slots");
    KernelServer::new_with_slots(declared::SERVER.recv, declared::SERVER.send).ok()
}

fn route_blocking(name: &[u8]) -> Option<(u32, u32)> {
    match route::route_with_nonce(name, NonceMismatchBudget::new(64)) {
        RouteRetryOutcome::Success { send_slot, recv_slot } => Some((send_slot, recv_slot)),
        _ => None,
    }
}

fn log_counter_snapshot(name: &[u8], value: u64) {
    // RFC-0068: per-counter telemetry folds out of the collapsed boot overview
    // (`NEXUS_LOG_EXPAND=metricsd` to recall it); proof boots (fold off) still print it.
    if nexus_abi::service_trace() {
        return;
    }
    nexus_log::info("metricsd", |line| {
        line.text("metrics snapshot counter name=");
        line.text(as_utf8_or_placeholder(name));
        line.text(" value=");
        line.dec(value);
    });
}

fn log_gauge_snapshot(name: &[u8], value: i64) {
    if nexus_abi::service_trace() {
        return;
    }
    nexus_log::info("metricsd", |line| {
        line.text("metrics snapshot gauge name=");
        line.text(as_utf8_or_placeholder(name));
        line.text(" value=");
        if value < 0 {
            line.text("-");
            line.dec(value.unsigned_abs());
        } else {
            line.dec(value as u64);
        }
    });
}

fn log_hist_snapshot(name: &[u8], count: u64, sum: u64) {
    if nexus_abi::service_trace() {
        return;
    }
    nexus_log::info("metricsd", |line| {
        line.text("metrics snapshot histogram name=");
        line.text(as_utf8_or_placeholder(name));
        line.text(" count=");
        line.dec(count);
        line.text(" sum=");
        line.dec(sum);
    });
}

fn log_span_end(
    name: &[u8],
    parent_span_id: u64,
    duration_ns: u64,
    status: u8,
    start_attrs: &[u8],
    end_attrs: &[u8],
) {
    let start_attrs_text = escaped_attrs_or_placeholder(start_attrs);
    let end_attrs_text = escaped_attrs_or_placeholder(end_attrs);
    nexus_log::info("metricsd", |line| {
        line.text("tracing span end name=");
        line.text(as_utf8_or_placeholder(name));
        line.text(" parent_span_id=");
        line.dec(parent_span_id);
        line.text(" duration_ns=");
        line.dec(duration_ns);
        line.text(" status=");
        line.dec(status as u64);
        line.text(" start_attrs=");
        line.text(start_attrs_text.as_str());
        line.text(" end_attrs=");
        line.text(end_attrs_text.as_str());
    });
}

fn metric_counter_record(name: &[u8], value: u64) -> String {
    format!("metric counter name={} value={}", as_utf8_or_placeholder(name), value)
}

fn metric_gauge_record(name: &[u8], value: i64) -> String {
    format!("metric gauge name={} value={}", as_utf8_or_placeholder(name), value)
}

fn metric_hist_record(name: &[u8], count: u64, sum: u64) -> String {
    format!("metric histogram name={} count={} sum={}", as_utf8_or_placeholder(name), count, sum)
}

fn span_end_record(
    name: &[u8],
    parent_span_id: u64,
    duration_ns: u64,
    status: u8,
    start_attrs: &[u8],
    end_attrs: &[u8],
) -> String {
    format!(
        "span end name={} parent_span_id={} duration_ns={} status={} start_attrs={} end_attrs={}",
        as_utf8_or_placeholder(name),
        parent_span_id,
        duration_ns,
        status,
        escaped_attrs_or_placeholder(start_attrs),
        escaped_attrs_or_placeholder(end_attrs),
    )
}

fn as_utf8_or_placeholder(bytes: &[u8]) -> &str {
    match core::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => "<bin>",
    }
}

fn escaped_attrs_or_placeholder(bytes: &[u8]) -> String {
    let Ok(text) = core::str::from_utf8(bytes) else {
        return String::from("<bin>");
    };
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn emit_line(message: &str) {
    // One atomic `debug_write` (via `debug_println`, which also owns the verdict
    // folding): the per-byte `debug_putc` fallback tears mid-line against the
    // kernel's locked log records and DROPS the tail — a torn ready marker is a
    // red ladder gate.
    let _ = nexus_abi::debug_println(message);
}

fn load_runtime_limits() -> RuntimeLimits {
    let source = include_str!("../../../../recipes/observability/metrics.toml");
    match RuntimeLimits::parse_toml(source) {
        Ok(cfg) => cfg,
        Err(_) => {
            emit_line("metricsd: config fallback defaults");
            RuntimeLimits::default()
        }
    }
}
