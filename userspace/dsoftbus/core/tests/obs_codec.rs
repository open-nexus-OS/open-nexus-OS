// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Host proofs for the obs paging codecs and limiter (TASK-0040 P1, RFC-0128 §6): ≤ 32 records
//! and ≤ 4096 B per logs page, ≤ 16 series per metrics page, cursor paging yields every record exactly
//! once, bounded decode refuses malformed or oversized payloads, the per-principal bucket (4/s burst 8).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 7 tests
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use dsoftbus_core::discovery::{DeviceId, MS};
use dsoftbus_core::obs::{
    logs_page, metrics_page, LogRecord, LogsPage, LogsQuery, MetricsPage, MetricsQuery, ObsLimiter,
    ObsReject, Series, LOGS_MAX_RECORDS, LOG_MSG_MAX_BYTES, METRICS_MAX_SERIES, PAGE_MAX_BYTES,
    SCOPE_MAX_BYTES,
};

fn record(ts: u64, scope: &str, msg_len: usize) -> LogRecord {
    LogRecord {
        ts_nsec: ts,
        level: 2,
        scope: scope.as_bytes().to_vec(),
        message: vec![b'm'; msg_len],
        fields: b"root=00ff\npeer=b".to_vec(),
    }
}

/// A journal with timestamp ties (runs of up to 3) and two scopes.
fn journal(n: u64, msg_len: usize) -> Vec<LogRecord> {
    (0..n)
        .map(|i| record(1_000 + i / 3, if i % 4 == 0 { "dsoftbusd" } else { "selftest" }, msg_len))
        .collect()
}

/// The deputy: asks "logd" for up to 32 records with ts ≥ since, then builds the page.
fn fetch_all(store: &[LogRecord], scope: &[u8]) -> Vec<LogRecord> {
    let mut since = 0;
    let mut out = Vec::new();
    for _ in 0..1_000 {
        let q = LogsQuery { since_nsec: since, max: LOGS_MAX_RECORDS as u8, scope: scope.to_vec() };
        let q = LogsQuery::decode(&q.encode().expect("encode query")).expect("decode query");
        let candidates: Vec<LogRecord> =
            store.iter().filter(|r| r.ts_nsec >= since).take(LOGS_MAX_RECORDS).cloned().collect();
        let exhausted = candidates.len() < LOGS_MAX_RECORDS;
        let page = logs_page(&q, &candidates, exhausted);
        let bytes = page.encode().expect("encode page");
        assert!(bytes.len() <= PAGE_MAX_BYTES);
        assert!(page.records.len() <= LOGS_MAX_RECORDS);
        let page = LogsPage::decode(&bytes).expect("decode page");
        assert!(page.next_since_nsec >= since, "the cursor never moves back");
        if page.records.is_empty() && page.next_since_nsec == since {
            return out; // the end: an empty page that did not move the cursor
        }
        out.extend(page.records);
        since = page.next_since_nsec;
    }
    panic!("paging did not end");
}

#[test]
fn logs_paging_yields_every_record_exactly_once() {
    for (n, msg_len) in [(0u64, 8usize), (5, 8), (100, 8), (97, LOG_MSG_MAX_BYTES)] {
        let store = journal(n, msg_len);
        assert_eq!(fetch_all(&store, b""), store, "all records, n={n} msg={msg_len}");
        let scoped: Vec<LogRecord> =
            store.iter().filter(|r| r.scope == b"dsoftbusd").cloned().collect();
        assert_eq!(fetch_all(&store, b"dsoftbusd"), scoped, "scoped records, n={n}");
    }
    // A sparse scope: whole 32-record logd answers match nothing, the empty pages still progress.
    let mut sparse: Vec<LogRecord> = (0..80).map(|i| record(2_000 + i, "selftest", 8)).collect();
    sparse.extend((0..3).map(|i| record(3_000 + i, "dsoftbusd", 8)));
    assert_eq!(fetch_all(&sparse, b"dsoftbusd"), sparse[80..].to_vec());
}

#[test]
fn logs_page_is_bounded_by_32_records_and_4096_bytes() {
    let small = journal(100, 8);
    let q = LogsQuery { since_nsec: 0, max: 32, scope: Vec::new() };
    let page = logs_page(&q, &small, true);
    assert!(page.records.len() <= LOGS_MAX_RECORDS && page.records.len() >= 30);
    let big = journal(100, LOG_MSG_MAX_BYTES);
    let page = logs_page(&q, &big, true);
    let bytes = page.encode().expect("encode");
    assert!(bytes.len() <= PAGE_MAX_BYTES, "{} B", bytes.len());
    assert!(page.records.len() < LOGS_MAX_RECORDS, "the byte bound cuts first for big records");
    // A smaller max is honored.
    let q3 = LogsQuery { max: 3, ..q };
    assert_eq!(logs_page(&q3, &small, true).records.len(), 3);
}

#[test]
fn metrics_paging_is_bounded_by_16_series_and_yields_each_once() {
    let all: Vec<Series> = (0..40u64)
        .map(|i| Series {
            kind: 1,
            name: format!("dsoftbusd.series.{i}").into_bytes(),
            labels: vec![b'l'; 192],
            value: i,
        })
        .collect();
    let mut cursor = 0;
    let mut seen = Vec::new();
    loop {
        let q = MetricsQuery::decode(&MetricsQuery { cursor, max: 16 }.encode().expect("q"))
            .expect("q");
        let page = metrics_page(&q, &all);
        let bytes = page.encode().expect("encode");
        assert!(bytes.len() <= PAGE_MAX_BYTES);
        assert!(page.series.len() <= METRICS_MAX_SERIES);
        let page = MetricsPage::decode(&bytes).expect("decode");
        if page.series.is_empty() {
            break;
        }
        seen.extend(page.series);
        cursor = page.next_cursor;
    }
    assert_eq!(seen, all);
}

#[test]
fn test_reject_obs_payload_over_limit() {
    let over_max = LogsQuery { since_nsec: 0, max: 33, scope: Vec::new() };
    assert_eq!(over_max.encode(), Err(ObsReject::OverLimit));
    let mut wire = LogsQuery { since_nsec: 0, max: 32, scope: Vec::new() }.encode().expect("ok");
    wire[8] = 33;
    assert_eq!(LogsQuery::decode(&wire), Err(ObsReject::OverLimit));
    let long_scope = LogsQuery { since_nsec: 0, max: 1, scope: vec![b's'; SCOPE_MAX_BYTES + 1] };
    assert_eq!(long_scope.encode(), Err(ObsReject::OverLimit));
    let mut wire = 0u64.to_le_bytes().to_vec();
    wire.extend([1, (SCOPE_MAX_BYTES + 1) as u8]);
    wire.extend(vec![b's'; SCOPE_MAX_BYTES + 1]);
    assert_eq!(LogsQuery::decode(&wire), Err(ObsReject::OverLimit));

    // Pages: more than 4096 B, more than 32 records, a field over its bound.
    assert_eq!(LogsPage::decode(&vec![0u8; PAGE_MAX_BYTES + 1]), Err(ObsReject::OverLimit));
    let mut too_many = vec![33u8];
    too_many.extend(0u64.to_le_bytes());
    assert_eq!(LogsPage::decode(&too_many), Err(ObsReject::OverLimit));
    let fat = LogsPage { next_since_nsec: 0, records: vec![record(1, "s", LOG_MSG_MAX_BYTES + 1)] };
    assert_eq!(fat.encode(), Err(ObsReject::OverLimit));
    let crowded = LogsPage { next_since_nsec: 0, records: journal(32, LOG_MSG_MAX_BYTES) };
    assert_eq!(crowded.encode(), Err(ObsReject::OverLimit), "32 big records exceed 4096 B");
    assert_eq!(MetricsQuery { cursor: 0, max: 17 }.encode(), Err(ObsReject::OverLimit));
    let mut seventeen = vec![17u8];
    seventeen.extend(0u32.to_le_bytes());
    assert_eq!(MetricsPage::decode(&seventeen), Err(ObsReject::OverLimit));
}

#[test]
fn malformed_obs_payloads_are_refused() {
    let q = LogsQuery { since_nsec: 7, max: 4, scope: b"dsoftbusd".to_vec() }.encode().expect("ok");
    assert_eq!(LogsQuery::decode(&q[..q.len() - 1]), Err(ObsReject::Truncated));
    let mut trailing = q.clone();
    trailing.push(0);
    assert_eq!(LogsQuery::decode(&trailing), Err(ObsReject::Malformed));
    let mut zero = q;
    zero[8] = 0;
    assert_eq!(LogsQuery::decode(&zero), Err(ObsReject::Malformed));
    let page = LogsPage { next_since_nsec: 9, records: journal(3, 8) }.encode().expect("ok");
    for cut in 1..page.len() {
        assert!(LogsPage::decode(&page[..cut]).is_err(), "cut at {cut}");
    }
    assert_eq!(MetricsQuery::decode(&[0, 0, 0]), Err(ObsReject::Truncated));
    assert_eq!(MetricsQuery::decode(&[0, 0, 0, 0, 0]), Err(ObsReject::Malformed));
}

#[test]
fn test_reject_obs_rate_limit_exceeded() {
    let a = DeviceId::from_static_key(&[0xa1; 32]);
    let b = DeviceId::from_static_key(&[0xb2; 32]);
    let mut lim = ObsLimiter::new();
    let granted = (0..12).filter(|_| lim.try_take(&a, 0)).count();
    assert_eq!(granted, 8, "12 requests against burst 8");
    assert!(!lim.try_take(&a, 250 * MS - 1));
    assert!(lim.try_take(&a, 250 * MS), "4/s: one token per 250 ms, refilled on arrival");
    assert!(lim.try_take(&b, 0), "another principal has its own bucket");
}

#[test]
fn query_round_trips() {
    let q = LogsQuery { since_nsec: u64::MAX - 1, max: 32, scope: vec![b'x'; SCOPE_MAX_BYTES] };
    assert_eq!(LogsQuery::decode(&q.encode().expect("ok")), Ok(q));
    let m = MetricsQuery { cursor: 123_456, max: 16 };
    assert_eq!(MetricsQuery::decode(&m.encode().expect("ok")), Ok(m));
}
