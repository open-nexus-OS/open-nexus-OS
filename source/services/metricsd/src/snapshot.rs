// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: metricsd's one read op, `OP_SNAPSHOT` (RFC-0128 D2.22, TASK-0040 P1): a bounded,
//! read-only page of the registry's series in registration order, for the bus's `obs/metrics`
//! deputy (dsoftbusd). The cursor is a series index; a page holds at most 16 series and its
//! answer at most 4096 bytes (`nexus_metrics::snapshot`); an empty page ends the snapshot.
//! Who may read is the OS half's decision (`os_lite`: a static reader set, deny by default).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `src/tests_snapshot.rs` (host)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use nexus_metrics::snapshot::{
    SnapshotSeries, KIND_COUNTER, KIND_GAUGE, KIND_HISTOGRAM, SNAPSHOT_MAX_SERIES,
    SNAPSHOT_PAGE_MAX,
};

use crate::{MetricKind, Registry};

/// The answer's fixed bytes (magic, op, status, nonce, cursor, count).
const ANSWER_HEADER: usize = 14;

impl Registry {
    /// Series `[cursor, …)` up to `max` (≤ 16) and the 4096-byte page; returns the next cursor
    /// (the index after the last series taken) and the page. Read-only.
    #[must_use]
    pub fn snapshot_page(&self, cursor: u32, max: u8) -> (u32, Vec<SnapshotSeries>) {
        let max = (max as usize).min(SNAPSHOT_MAX_SERIES);
        let start = (cursor as usize).min(self.series.len());
        let mut page = Vec::with_capacity(max);
        let mut bytes = ANSWER_HEADER;
        let mut next = start;
        for entry in &self.series[start..] {
            let (kind, value) = match entry.kind {
                MetricKind::Counter => (KIND_COUNTER, entry.counter_value),
                MetricKind::Gauge => (KIND_GAUGE, entry.gauge_value as u64),
                MetricKind::Histogram => (KIND_HISTOGRAM, entry.histogram.count),
            };
            let series = SnapshotSeries {
                kind,
                name: entry.name.clone(),
                labels: entry.labels.clone(),
                value,
            };
            if page.len() == max || bytes + series.encoded_len() > SNAPSHOT_PAGE_MAX {
                break;
            }
            bytes += series.encoded_len();
            page.push(series);
            next += 1;
        }
        (u32::try_from(next).unwrap_or(u32::MAX), page)
    }
}
