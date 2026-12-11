// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Tracing across nodes (RFC-0128 §6, D2.19–D2.21, TASK-0038 P1). An outgoing call
//! starts its trace at the edge: a context `{root_node, trace, parent_span}` rides on the
//! stream's OPEN, sampled when `trace % 8 == 0` or forced by the local API (no RNG). A served
//! stream whose context is sampled gets a server-side span through metricsd
//! (`OP_SPAN_START/END`, attrs `root=<hex>\npeer=<id>`), the line `dsoftbusd: trace context
//! propagated root=<hex> trace=<T>`, and a logd record (scope `dsoftbusd.trace`) committed
//! BEFORE the answer leaves — the record the opener's node reads back through `obs/logs`.
//! Ids, never payload. No baggage, no clock alignment.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the context codec and sampling in dsoftbus-core (`tests/trace_ctx.rs`); QEMU:
//!   `dsoftbusd: trace context propagated`, `SELFTEST: trace cross-node ok`
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::format;

use dsoftbus_core::discovery::DeviceId;
use dsoftbus_core::trace_ctx::{SpanId, TraceContext, TraceId};

use crate::os::gateway::GatewayState;
use crate::os::observability::{logd_append, span_end, span_start, trace};

/// The logd scope of the server-side span records.
pub(crate) const TRACE_SCOPE: &[u8] = b"dsoftbusd.trace";

/// A new edge context for a call this node starts.
pub(crate) fn edge(gw: &mut GatewayState, own: &DeviceId, forced: bool) -> TraceContext {
    let trace = gw.traces.next_trace_id().0;
    let span = gw.spans.next_span_id().0;
    TraceContext::start_at_edge(own.as_str(), TraceId(trace), SpanId(span), forced)
}

/// The span of one served stream.
pub(crate) struct ServerSpan {
    span: u64,
    trace: u64,
    parent: u64,
    root: u32,
    recorded: bool,
}

/// Starts the server-side span when the opener's context is sampled (an unsampled parent gives
/// no span).
pub(crate) fn begin(
    gw: &mut GatewayState,
    ctx: &TraceContext,
    peer: &DeviceId,
    now_ns: u64,
) -> Option<ServerSpan> {
    if !ctx.is_sampled() {
        return None;
    }
    let span = gw.spans.next_span_id().0;
    let attrs = format!("root={:08x}\npeer={}", ctx.root_node, peer.as_str());
    let recorded = span_start(span, ctx.trace.0, ctx.parent_span.0, now_ns, attrs.as_bytes());
    trace(&format!(
        "dsoftbusd: trace context propagated root={:08x} trace={}",
        ctx.root_node, ctx.trace.0
    ));
    Some(ServerSpan {
        span,
        trace: ctx.trace.0,
        parent: ctx.parent_span.0,
        root: ctx.root_node,
        recorded,
    })
}

/// Ends the span: the logd record first (committed before the answer leaves), then the
/// metricsd end.
pub(crate) fn end(s: ServerSpan, now_ns: u64, ok: bool) {
    let msg =
        format!("span trace={} parent={} span={} root={:08x}", s.trace, s.parent, s.span, s.root);
    let _ = logd_append(TRACE_SCOPE, msg.as_bytes());
    if s.recorded {
        span_end(s.span, now_ns, u8::from(!ok));
    }
}
