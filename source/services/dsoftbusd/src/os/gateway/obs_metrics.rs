// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The `obs/metrics` bus stream (`obs.metrics.read`, RFC-0128 §6, D2.22/D2.23): the
//! request is a `MetricsQuery {cursor, max ≤ 16}`; dsoftbusd asks metricsd's read-only
//! `OP_SNAPSHOT` on its declared leg as the deputy and answers one `MetricsPage` ≤ 4096 B (the
//! cursor is metricsd's series index; an empty page ends). Authorization and the principal's
//! bucket ran before this is called.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: codecs in dsoftbus-core (`tests/obs_codec.rs`) and nexus-metrics (`snapshot`);
//!   QEMU (`SELFTEST: obs metrics read ok`)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use dsoftbus_core::obs::{MetricsPage, MetricsQuery, Series};

use crate::os::observability::metrics_snapshot;

/// Serves one query: the encoded page, or empty (malformed query, metricsd refused).
pub(crate) fn serve(request: &[u8]) -> Vec<u8> {
    let Ok(query) = MetricsQuery::decode(request) else { return Vec::new() };
    let Some(snap) = metrics_snapshot(query.cursor, query.max) else { return Vec::new() };
    if snap.status != nexus_metrics::STATUS_OK {
        return Vec::new();
    }
    let series = snap
        .series
        .into_iter()
        .map(|s| Series { kind: s.kind, name: s.name, labels: s.labels, value: s.value })
        .collect();
    MetricsPage { next_cursor: snap.next_cursor, series }.encode().unwrap_or_default()
}
