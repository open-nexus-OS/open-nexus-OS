// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The trace context a mux OPEN carries across nodes (RFC-0128 §6, D2.19/D2.20): a 22 B value
//! `{ver 1, flags (bit0 sampled, bit1 forced), root_node:u32 = FNV-1a(root device id), trace:u64,
//! parent_span:u64}`, little-endian, no baggage. Sampling is decided once at the edge (`trace % 8 == 0`
//! or forced) and followed downstream; no RNG.
//! OWNERS: @runtime
//! STATUS: Functional (host-proven; the daemon wiring is CW5)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/trace_ctx.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

/// Length of the context value inside its TLV (the TLV header `{type:u8, len:u8}` is extra).
pub const CONTEXT_LEN: usize = 22;
/// The one version this node writes and reads; any other version is ignored on receipt.
pub const CONTEXT_VERSION: u8 = 1;
/// The trace is recorded (decided at the edge, followed downstream).
pub const FLAG_SAMPLED: u8 = 0b01;
/// The local API forced sampling regardless of the trace id.
pub const FLAG_FORCED: u8 = 0b10;
/// Edge sampling rule: one trace in this many is sampled.
pub const SAMPLE_EVERY: u64 = 8;

const KNOWN_FLAGS: u8 = FLAG_SAMPLED | FLAG_FORCED;
const _: () = assert!(CONTEXT_LEN == 1 + 1 + 4 + 8 + 8);
const _: () = assert!(CONTEXT_LEN <= u8::MAX as usize);

/// Trace identifier. Mirrors `nexus_metrics::TraceId(u64)` (the SSOT, nexus-metrics:80): that crate is
/// `std` unless built with its OS IPC feature, so this `no_std` core keeps a local newtype of the same
/// shape; the daemon converts with `.0`. Unique across nodes as the pair `(root_node, trace)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct TraceId(pub u64);

/// Span identifier; mirrors `nexus_metrics::SpanId(u64)` for the same reason as [`TraceId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct SpanId(pub u64);

/// Why a context value was refused. A refused context resets its stream (`mux.reject.bad_context`).
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextReject {
    /// The value is empty, or carries version 1 with a length other than [`CONTEXT_LEN`].
    BadLength,
}

/// FNV-1a 32-bit over `bytes` (offset basis 2166136261, prime 16777619).
#[must_use]
pub fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in bytes {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// The `root_node` field for a trace started on the node with this device id.
#[must_use]
pub fn root_node_of(device_id: &str) -> u32 {
    fnv1a32(device_id.as_bytes())
}

/// The edge sampling rule (D2.20): `trace % 8 == 0`, or forced by the local API.
#[must_use]
pub const fn edge_samples(trace: TraceId, forced: bool) -> bool {
    forced || trace.0.is_multiple_of(SAMPLE_EVERY)
}

/// A decoded trace context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceContext {
    flags: u8,
    pub root_node: u32,
    pub trace: TraceId,
    pub parent_span: SpanId,
}

impl TraceContext {
    /// Starts a trace at the edge (the node where it begins): the sampling decision is made here once.
    #[must_use]
    pub fn start_at_edge(root_device_id: &str, trace: TraceId, span: SpanId, forced: bool) -> Self {
        let mut flags = 0;
        if edge_samples(trace, forced) {
            flags |= FLAG_SAMPLED;
        }
        if forced {
            flags |= FLAG_FORCED;
        }
        Self { flags, root_node: root_node_of(root_device_id), trace, parent_span: span }
    }

    /// The context a downstream hop carries: same root, trace and decision; `span` becomes the parent.
    #[must_use]
    pub fn child(&self, span: SpanId) -> Self {
        Self { flags: self.flags, root_node: self.root_node, trace: self.trace, parent_span: span }
    }

    /// Whether the serving node records a span for this context (downstream follows the parent).
    #[must_use]
    pub const fn is_sampled(&self) -> bool {
        self.flags & (FLAG_SAMPLED | FLAG_FORCED) != 0
    }

    #[must_use]
    pub const fn is_forced(&self) -> bool {
        self.flags & FLAG_FORCED != 0
    }

    #[must_use]
    pub const fn flags(&self) -> u8 {
        self.flags
    }

    /// The 22 B value (little-endian fields).
    #[must_use]
    pub fn encode(&self) -> [u8; CONTEXT_LEN] {
        let mut out = [0u8; CONTEXT_LEN];
        out[0] = CONTEXT_VERSION;
        out[1] = self.flags;
        out[2..6].copy_from_slice(&self.root_node.to_le_bytes());
        out[6..14].copy_from_slice(&self.trace.0.to_le_bytes());
        out[14..22].copy_from_slice(&self.parent_span.0.to_le_bytes());
        out
    }

    /// Decodes a context value. `Ok(None)`: an unknown version, ignored (the stream proceeds without a
    /// context). `Err(BadLength)`: empty, or version 1 with a length ≠ 22 — the stream resets. Unknown
    /// flag bits are dropped.
    pub fn decode(value: &[u8]) -> Result<Option<Self>, ContextReject> {
        let Some(&ver) = value.first() else {
            return Err(ContextReject::BadLength);
        };
        if ver != CONTEXT_VERSION {
            return Ok(None);
        }
        let Ok(v) = <&[u8; CONTEXT_LEN]>::try_from(value) else {
            return Err(ContextReject::BadLength);
        };
        let root_node = u32::from_le_bytes([v[2], v[3], v[4], v[5]]);
        let mut trace = [0u8; 8];
        trace.copy_from_slice(&v[6..14]);
        let mut parent = [0u8; 8];
        parent.copy_from_slice(&v[14..22]);
        Ok(Some(Self {
            flags: v[1] & KNOWN_FLAGS,
            root_node,
            trace: TraceId(u64::from_le_bytes(trace)),
            parent_span: SpanId(u64::from_le_bytes(parent)),
        }))
    }
}
