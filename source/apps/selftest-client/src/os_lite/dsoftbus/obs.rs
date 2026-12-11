// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Remote observability reads over dsoftbusd's local API (TASK-0040 P1, TASK-0038 P1):
//! `obs/logs` and `obs/metrics` pages of a peer, encoded and decoded with the bus's own bounded
//! codecs (`dsoftbus_core::obs`), and the scans the os2vm ladder needs — a record whose message
//! matches, a counter by name. A scan pages forward one page per step of the caller's window, so
//! the reads stay under the peer's obs bucket (4/s) and end at the window's one deadline.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU 2-VM ladder (`just test-os os2vm`)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

extern crate alloc;

use dsoftbus_core::obs::{LogsPage, LogsQuery, MetricsPage, MetricsQuery};

use super::bus::{self, op, reason, BusErr};
use super::pace::Window;

/// Records per page the scans ask for (the codec's bound).
const PAGE_RECORDS: u8 = 32;
/// Series per page the scans ask for (the codec's bound).
const PAGE_SERIES: u8 = 16;

/// One `obs/logs` page of `peer`: records with timestamp ≥ `since` and scope `scope`.
pub(crate) fn logs_page(peer: u8, since: u64, max: u8, scope: &[u8]) -> Result<LogsPage, BusErr> {
    let query = LogsQuery { since_nsec: since, max, scope: scope.to_vec() };
    let frame = query.encode().map_err(|_| BusErr::Malformed)?;
    let answer = bus::inner(op::OBS_LOGS, peer, &frame)?;
    LogsPage::decode(&answer).map_err(|_| BusErr::Malformed)
}

fn metrics_page(peer: u8, cursor: u32) -> Result<MetricsPage, BusErr> {
    let frame =
        MetricsQuery { cursor, max: PAGE_SERIES }.encode().map_err(|_| BusErr::Malformed)?;
    let answer = bus::inner(op::OBS_METRICS, peer, &frame)?;
    MetricsPage::decode(&answer).map_err(|_| BusErr::Malformed)
}

/// Pages `scope`'s records of `peer` from the beginning until one message satisfies `hit`:
/// `Ok(true)` found; `Ok(false)` the stream ended (a cursor that did not move) or the window's
/// deadline came first. An EMPTY page with a moved cursor is not the end: the peer filters the
/// scope over a bounded slice of its journal, so a slice without a match answers empty and
/// moves on (`dsoftbus_core::obs::logs_page`).
pub(crate) fn scan_logs(
    peer: u8,
    scope: &[u8],
    w: &mut Window<'_>,
    hit: impl Fn(&[u8]) -> bool,
) -> Result<bool, BusErr> {
    let mut since = 0u64;
    loop {
        // The peer's per-principal bucket (4/s, burst 8) may refuse a page: wait for the next
        // step and ask for the SAME page again, inside the one window.
        let page = match logs_page(peer, since, PAGE_RECORDS, scope) {
            Err(BusErr::Refused(reason::RATE_LIMIT)) => {
                if !w.next() {
                    return Ok(false);
                }
                continue;
            }
            other => other?,
        };
        if page.records.iter().any(|r| hit(&r.message)) {
            return Ok(true);
        }
        if page.next_since_nsec <= since {
            return Ok(false);
        }
        since = page.next_since_nsec;
        if !w.next() {
            return Ok(false);
        }
    }
}

/// The value of `peer`'s first series named `name`, paging through every series (`None` = not
/// there before the stream or the window ended).
pub(crate) fn find_series(
    peer: u8,
    name: &[u8],
    w: &mut Window<'_>,
) -> Result<Option<u64>, BusErr> {
    let mut cursor = 0u32;
    loop {
        let page = metrics_page(peer, cursor)?;
        if let Some(s) = page.series.iter().find(|s| s.name.as_slice() == name) {
            return Ok(Some(s.value));
        }
        if page.series.is_empty() || page.next_cursor <= cursor {
            return Ok(None);
        }
        cursor = page.next_cursor;
        if !w.next() {
            return Ok(None);
        }
    }
}
