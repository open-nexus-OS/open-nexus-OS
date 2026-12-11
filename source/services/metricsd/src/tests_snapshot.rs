// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host tests for `OP_SNAPSHOT` (RFC-0128 D2.22): paging, the page bounds, read-only-ness.

use super::*;
use nexus_metrics::snapshot::{
    decode_snapshot_request, encode_snapshot_request, encode_snapshot_response,
    SNAPSHOT_MAX_SERIES, SNAPSHOT_PAGE_MAX,
};

fn filled(n: usize) -> Registry {
    let mut reg = Registry::new();
    for i in 0..n {
        let name = alloc::format!("dsoftbusd.series.{i}");
        let labels = alloc::format!("svc=dsoftbusd\nidx={i}\n");
        assert!(reg.counter_inc(1, name.as_bytes(), labels.as_bytes(), i as u64 + 1).is_ok());
    }
    reg
}

#[test]
fn snapshot_pages_every_series_exactly_once() {
    let reg = filled(40);
    let mut cursor = 0u32;
    let mut seen = Vec::new();
    loop {
        let (next, page) = reg.snapshot_page(cursor, 16);
        if page.is_empty() {
            assert_eq!(next, cursor);
            break;
        }
        assert!(page.len() <= SNAPSHOT_MAX_SERIES);
        seen.extend(page.into_iter().map(|s| s.value));
        cursor = next;
    }
    assert_eq!(seen, (1..=40).collect::<Vec<u64>>());
}

#[test]
fn test_reject_snapshot_over_page_limit() {
    // A request above 16 series is refused before the registry is read.
    let mut req = encode_snapshot_request(1, 0, 16).unwrap();
    req[12] = (SNAPSHOT_MAX_SERIES + 1) as u8;
    assert_eq!(decode_snapshot_request(&req), Err(nexus_metrics::DecodeError::OverLimit));
    // Series of the largest shape: a page never exceeds 4096 bytes.
    let mut reg = Registry::new();
    for i in 0..SNAPSHOT_MAX_SERIES {
        let mut name = alloc::vec![b'n'; MAX_METRIC_NAME_LEN];
        name[0] = b'a' + i as u8;
        let labels = alloc::vec![b'l'; MAX_LABELS_LEN];
        assert!(reg.counter_inc(i as u64, &name, &labels, 1).is_ok());
    }
    let (next, page) = reg.snapshot_page(0, u8::MAX);
    assert!(page.len() <= SNAPSHOT_MAX_SERIES);
    let bytes = encode_snapshot_response(1, 0, next, &page).unwrap();
    assert!(bytes.len() <= SNAPSHOT_PAGE_MAX);
}

#[test]
fn snapshot_is_read_only() {
    let mut reg = filled(3);
    let _ = reg.snapshot_page(0, 16);
    let _ = reg.snapshot_page(99, 16);
    assert_eq!(reg.counter_inc(1, b"dsoftbusd.series.0", b"svc=dsoftbusd\nidx=0\n", 1), Ok(2));
}
