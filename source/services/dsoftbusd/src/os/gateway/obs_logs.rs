// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The `obs/logs` bus stream (`obs.logs.read`, RFC-0128 §6, D2.22/D2.23): the request
//! is a `LogsQuery` cursor `{since_nsec, max ≤ 32, scope ≤ 32 B}`; dsoftbusd reads logd's RAM
//! journal as the deputy (QUERY v2 on its declared leg, ≤ 8 logd pages of ≤ 512 B per request)
//! and answers one `LogsPage` ≤ 4096 B with the next cursor (`dsoftbus_core::obs::logs_page`:
//! every record exactly once across pages; the stream ends with an empty page whose cursor did
//! not move). The authorization and the principal's bucket ran before this is called.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the page codec and builder in dsoftbus-core (`tests/obs_codec.rs`); QEMU
//!   (`SELFTEST: obs logs read ok`)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use dsoftbus_core::obs::{logs_page, LogRecord, LogsQuery, LOGS_MAX_RECORDS};
use nexus_ipc::logd_wire::parse_query_response_v2;

use crate::os::observability::logd_query;

/// logd pages read per request at most.
const LOGD_PAGES_MAX: usize = 8;

/// Serves one query: the encoded page, or empty (malformed query, logd unreachable).
pub(crate) fn serve(request: &[u8]) -> Vec<u8> {
    let Ok(query) = LogsQuery::decode(request) else { return Vec::new() };
    let Some((candidates, exhausted)) = collect(&query) else { return Vec::new() };
    logs_page(&query, &candidates, exhausted).encode().unwrap_or_default()
}

/// Records from `query.since_nsec` on, in journal order; `exhausted` = logd had no more.
fn collect(query: &LogsQuery) -> Option<(Vec<LogRecord>, bool)> {
    let mut out: Vec<LogRecord> = Vec::new();
    let mut since = query.since_nsec;
    let mut last_id: Option<u64> = None;
    let want = query.max as usize + 1;
    for _ in 0..LOGD_PAGES_MAX {
        let frame = logd_query(since, LOGS_MAX_RECORDS as u16)?;
        let (_, hdr, records) = parse_query_response_v2(&frame).ok()?;
        if hdr.status != 0 {
            return None;
        }
        let mut fresh = 0usize;
        let mut max_ts = since;
        for rec in records {
            let Ok(rec) = rec else { break };
            // The next page starts AT the last timestamp (inclusive), so a run of one timestamp
            // across logd's page edge is not skipped; ids already taken are.
            if last_id.is_some_and(|id| rec.record_id <= id) {
                continue;
            }
            last_id = Some(rec.record_id);
            max_ts = max_ts.max(rec.timestamp_nsec);
            fresh += 1;
            out.push(LogRecord {
                ts_nsec: rec.timestamp_nsec,
                level: rec.level,
                scope: rec.scope.to_vec(),
                message: rec.message.to_vec(),
                fields: rec.fields.to_vec(),
            });
        }
        if fresh == 0 {
            return Some((out, true));
        }
        let matched =
            out.iter().filter(|r| query.scope.is_empty() || r.scope == query.scope).count();
        if matched >= want {
            return Some((out, false));
        }
        since = max_ts;
    }
    Some((out, false))
}
