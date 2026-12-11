// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Remote observability as paged bus streams (RFC-0128 §6, D2.22/D2.23, TASK-0040 P1):
//! `obs/logs` cursor `{since_nsec, max ≤ 32, scope ≤ 32 B}` → a records page ≤ 4096 B + the next cursor;
//! `obs/metrics` `{cursor, max ≤ 16}` → a series page ≤ 4096 B + the next cursor. Bounded little-endian
//! codecs that refuse malformed or oversized input, the page builders (every record exactly once across
//! pages), and the per-principal request bucket (4/s, burst 8; lazy, no deadline).
//! OWNERS: @runtime
//! STATUS: Functional (host-proven; the logd/metricsd deputies are CW5)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/obs_codec.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use crate::discovery::buckets::{TokenBucket, OBS_BURST, OBS_PER_TOKEN_NS};
use crate::discovery::DeviceId;

/// Every obs answer page, encoded, is at most this long.
pub const PAGE_MAX_BYTES: usize = 4096;
pub const LOGS_MAX_RECORDS: usize = 32;
pub const SCOPE_MAX_BYTES: usize = 32;
/// logd's stored message / fields bounds (journal STORE_MAX_MSG_LEN / STORE_MAX_FIELDS_LEN).
pub const LOG_MSG_MAX_BYTES: usize = 128;
pub const LOG_FIELDS_MAX_BYTES: usize = 128;
pub const METRICS_MAX_SERIES: usize = 16;
/// nexus-metrics MAX_METRIC_NAME_LEN / MAX_LABELS_LEN.
pub const METRIC_NAME_MAX_BYTES: usize = 48;
pub const METRIC_LABELS_MAX_BYTES: usize = 192;
/// Principals the obs limiter tracks (= the peer table's capacity); above it the least recently used.
pub const OBS_PRINCIPALS: usize = 16;

const LOGS_QUERY_FIXED: usize = 8 + 1 + 1;
const LOGS_PAGE_HEADER: usize = 1 + 8;
const LOG_RECORD_FIXED: usize = 8 + 1 + 1 + 1 + 1;
const METRICS_QUERY_LEN: usize = 4 + 1;
const METRICS_PAGE_HEADER: usize = 1 + 4;
const SERIES_FIXED: usize = 1 + 1 + 1 + 8;
const LOG_RECORD_MAX: usize =
    LOG_RECORD_FIXED + SCOPE_MAX_BYTES + LOG_MSG_MAX_BYTES + LOG_FIELDS_MAX_BYTES;
const SERIES_MAX: usize = SERIES_FIXED + METRIC_NAME_MAX_BYTES + METRIC_LABELS_MAX_BYTES;

const _: () = assert!(LOGS_MAX_RECORDS <= u8::MAX as usize);
const _: () = assert!(METRICS_MAX_SERIES <= u8::MAX as usize);
const _: () = assert!(LOGS_PAGE_HEADER + LOG_RECORD_MAX <= PAGE_MAX_BYTES);
// Sixteen series of the largest shape always fit one page.
const _: () = assert!(METRICS_PAGE_HEADER + METRICS_MAX_SERIES * SERIES_MAX <= PAGE_MAX_BYTES);
const _: () = assert!(METRIC_LABELS_MAX_BYTES <= u8::MAX as usize);

/// Why an obs payload was refused.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObsReject {
    /// Shorter than its declared shape.
    Truncated,
    /// A count, length or page over its bound (`max`, scope, record fields, 4096 B).
    OverLimit,
    /// Bytes after the declared shape, or a zero `max`.
    Malformed,
}

/// `obs/logs` request: records with timestamp ≥ `since_nsec` (and scope equal to `scope` unless empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogsQuery {
    pub since_nsec: u64,
    pub max: u8,
    pub scope: Vec<u8>,
}

/// One log record as `obs/logs` carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRecord {
    pub ts_nsec: u64,
    pub level: u8,
    pub scope: Vec<u8>,
    pub message: Vec<u8>,
    pub fields: Vec<u8>,
}

/// One `obs/logs` answer: the records and the cursor that continues after them. The stream ends with
/// an empty page whose cursor did not move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogsPage {
    pub next_since_nsec: u64,
    pub records: Vec<LogRecord>,
}

/// `obs/metrics` request: series from index `cursor`, at most `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetricsQuery {
    pub cursor: u32,
    pub max: u8,
}

/// One metric series (nexus-metrics kinds: 1 counter, 2 gauge, 3 histogram; `value` raw 64 bits).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Series {
    pub kind: u8,
    pub name: Vec<u8>,
    pub labels: Vec<u8>,
    pub value: u64,
}

/// One `obs/metrics` answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetricsPage {
    pub next_cursor: u32,
    pub series: Vec<Series>,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ObsReject> {
        if self.0.len() < n {
            return Err(ObsReject::Truncated);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, ObsReject> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, ObsReject> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ObsReject> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }

    /// A `len:u8` + bytes field of at most `max` bytes.
    fn field(&mut self, max: usize) -> Result<Vec<u8>, ObsReject> {
        let n = self.u8()? as usize;
        if n > max {
            return Err(ObsReject::OverLimit);
        }
        Ok(self.take(n)?.to_vec())
    }

    fn end(&self) -> Result<(), ObsReject> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(ObsReject::Malformed)
        }
    }
}

fn check_len(bytes: &[u8]) -> Result<(), ObsReject> {
    if bytes.len() > PAGE_MAX_BYTES {
        Err(ObsReject::OverLimit)
    } else {
        Ok(())
    }
}

fn check_max(max: u8, limit: usize) -> Result<(), ObsReject> {
    if max == 0 {
        Err(ObsReject::Malformed)
    } else if max as usize > limit {
        Err(ObsReject::OverLimit)
    } else {
        Ok(())
    }
}

fn put_field(out: &mut Vec<u8>, bytes: &[u8], max: usize) -> Result<(), ObsReject> {
    if bytes.len() > max {
        return Err(ObsReject::OverLimit);
    }
    out.push(bytes.len() as u8);
    out.extend_from_slice(bytes);
    Ok(())
}

impl LogsQuery {
    pub fn encode(&self) -> Result<Vec<u8>, ObsReject> {
        check_max(self.max, LOGS_MAX_RECORDS)?;
        let mut out = Vec::with_capacity(LOGS_QUERY_FIXED + self.scope.len());
        out.extend_from_slice(&self.since_nsec.to_le_bytes());
        out.push(self.max);
        put_field(&mut out, &self.scope, SCOPE_MAX_BYTES)?;
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ObsReject> {
        if bytes.len() > LOGS_QUERY_FIXED + SCOPE_MAX_BYTES {
            return Err(ObsReject::OverLimit);
        }
        let mut r = Reader(bytes);
        let since_nsec = r.u64()?;
        let max = r.u8()?;
        check_max(max, LOGS_MAX_RECORDS)?;
        let scope = r.field(SCOPE_MAX_BYTES)?;
        r.end()?;
        Ok(Self { since_nsec, max, scope })
    }

    fn matches(&self, rec: &LogRecord) -> bool {
        rec.ts_nsec >= self.since_nsec && (self.scope.is_empty() || rec.scope == self.scope)
    }
}

impl LogRecord {
    fn encoded_len(&self) -> usize {
        LOG_RECORD_FIXED + self.scope.len() + self.message.len() + self.fields.len()
    }

    fn fits(&self) -> bool {
        self.scope.len() <= SCOPE_MAX_BYTES
            && self.message.len() <= LOG_MSG_MAX_BYTES
            && self.fields.len() <= LOG_FIELDS_MAX_BYTES
    }

    fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), ObsReject> {
        out.extend_from_slice(&self.ts_nsec.to_le_bytes());
        out.push(self.level);
        put_field(out, &self.scope, SCOPE_MAX_BYTES)?;
        put_field(out, &self.message, LOG_MSG_MAX_BYTES)?;
        put_field(out, &self.fields, LOG_FIELDS_MAX_BYTES)
    }

    fn decode_from(r: &mut Reader<'_>) -> Result<Self, ObsReject> {
        Ok(Self {
            ts_nsec: r.u64()?,
            level: r.u8()?,
            scope: r.field(SCOPE_MAX_BYTES)?,
            message: r.field(LOG_MSG_MAX_BYTES)?,
            fields: r.field(LOG_FIELDS_MAX_BYTES)?,
        })
    }
}

impl LogsPage {
    pub fn encode(&self) -> Result<Vec<u8>, ObsReject> {
        if self.records.len() > LOGS_MAX_RECORDS {
            return Err(ObsReject::OverLimit);
        }
        let mut out = Vec::new();
        out.push(self.records.len() as u8);
        out.extend_from_slice(&self.next_since_nsec.to_le_bytes());
        for rec in &self.records {
            rec.encode_into(&mut out)?;
        }
        check_len(&out)?;
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ObsReject> {
        check_len(bytes)?;
        let mut r = Reader(bytes);
        let count = r.u8()? as usize;
        if count > LOGS_MAX_RECORDS {
            return Err(ObsReject::OverLimit);
        }
        let next_since_nsec = r.u64()?;
        let mut records = Vec::with_capacity(count);
        for _ in 0..count {
            records.push(LogRecord::decode_from(&mut r)?);
        }
        r.end()?;
        Ok(Self { next_since_nsec, records })
    }
}

/// Builds one `obs/logs` page from `candidates` — records ordered by timestamp, the deputy's logd
/// answer for `ts ≥ query.since_nsec`; `exhausted` says it holds every such record. The page takes
/// matching records up to `query.max` and 4096 B. The cursor continues after the page; a timestamp
/// shared across the page boundary is moved wholly to the next page, so paging yields every record
/// exactly once. Bound: a run of one timestamp longer than a page continues after that timestamp.
/// Records over the field bounds are skipped (logd stores within them).
#[must_use]
pub fn logs_page(query: &LogsQuery, candidates: &[LogRecord], exhausted: bool) -> LogsPage {
    let max = (query.max as usize).min(LOGS_MAX_RECORDS);
    let mut records: Vec<LogRecord> = Vec::new();
    let mut bytes = LOGS_PAGE_HEADER;
    let mut next = None;
    for rec in candidates.iter().filter(|r| query.matches(r) && r.fits()) {
        if records.len() == max || bytes + rec.encoded_len() > PAGE_MAX_BYTES {
            next = Some(rec);
            break;
        }
        bytes += rec.encoded_len();
        records.push(rec.clone());
    }
    let Some(last_ts) = records.last().map(|r| r.ts_nsec) else {
        // Nothing matched. If the source holds more, move past what was scanned (records at the last
        // scanned timestamp are scanned again), so the empty page still makes progress.
        let scanned = candidates.iter().rev().map(|r| r.ts_nsec).find(|t| *t >= query.since_nsec);
        let next_since_nsec = match scanned {
            Some(t) if !exhausted && t > query.since_nsec => t,
            Some(t) if !exhausted => t.saturating_add(1),
            _ => query.since_nsec,
        };
        return LogsPage { next_since_nsec, records };
    };
    let tie = match next {
        Some(n) => n.ts_nsec == last_ts,
        None => !exhausted,
    };
    if tie {
        let first_of_run = records.iter().position(|r| r.ts_nsec == last_ts).unwrap_or(0);
        if first_of_run > 0 {
            records.truncate(first_of_run);
            return LogsPage { next_since_nsec: last_ts, records };
        }
    }
    LogsPage { next_since_nsec: last_ts.saturating_add(1), records }
}

impl MetricsQuery {
    pub fn encode(&self) -> Result<Vec<u8>, ObsReject> {
        check_max(self.max, METRICS_MAX_SERIES)?;
        let mut out = Vec::with_capacity(METRICS_QUERY_LEN);
        out.extend_from_slice(&self.cursor.to_le_bytes());
        out.push(self.max);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ObsReject> {
        if bytes.len() > METRICS_QUERY_LEN {
            return Err(ObsReject::Malformed);
        }
        let mut r = Reader(bytes);
        let cursor = r.u32()?;
        let max = r.u8()?;
        check_max(max, METRICS_MAX_SERIES)?;
        r.end()?;
        Ok(Self { cursor, max })
    }
}

impl MetricsPage {
    pub fn encode(&self) -> Result<Vec<u8>, ObsReject> {
        if self.series.len() > METRICS_MAX_SERIES {
            return Err(ObsReject::OverLimit);
        }
        let mut out = Vec::new();
        out.push(self.series.len() as u8);
        out.extend_from_slice(&self.next_cursor.to_le_bytes());
        for s in &self.series {
            out.push(s.kind);
            put_field(&mut out, &s.name, METRIC_NAME_MAX_BYTES)?;
            put_field(&mut out, &s.labels, METRIC_LABELS_MAX_BYTES)?;
            out.extend_from_slice(&s.value.to_le_bytes());
        }
        check_len(&out)?;
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ObsReject> {
        check_len(bytes)?;
        let mut r = Reader(bytes);
        let count = r.u8()? as usize;
        if count > METRICS_MAX_SERIES {
            return Err(ObsReject::OverLimit);
        }
        let next_cursor = r.u32()?;
        let mut series = Vec::with_capacity(count);
        for _ in 0..count {
            series.push(Series {
                kind: r.u8()?,
                name: r.field(METRIC_NAME_MAX_BYTES)?,
                labels: r.field(METRIC_LABELS_MAX_BYTES)?,
                value: r.u64()?,
            });
        }
        r.end()?;
        Ok(Self { next_cursor, series })
    }
}

/// Builds one `obs/metrics` page from the deputy's snapshot (`all`, a stable order): series
/// `[cursor, cursor + max)`; series over the field bounds are skipped. An empty page ends.
#[must_use]
pub fn metrics_page(query: &MetricsQuery, all: &[Series]) -> MetricsPage {
    let start = (query.cursor as usize).min(all.len());
    let max = (query.max as usize).min(METRICS_MAX_SERIES);
    let end = start.saturating_add(max).min(all.len());
    let series = all[start..end]
        .iter()
        .filter(|s| {
            s.name.len() <= METRIC_NAME_MAX_BYTES && s.labels.len() <= METRIC_LABELS_MAX_BYTES
        })
        .cloned()
        .collect();
    let next_cursor = u32::try_from(end).unwrap_or(u32::MAX);
    MetricsPage { next_cursor, series }
}

/// The per-principal obs request bucket (4/s, burst 8), keyed by the authenticated remote principal.
#[derive(Debug, Default)]
pub struct ObsLimiter {
    slots: Vec<(DeviceId, TokenBucket, u64)>,
}

impl ObsLimiter {
    #[must_use]
    pub fn new() -> Self {
        Self { slots: Vec::with_capacity(OBS_PRINCIPALS) }
    }

    /// `true` if `principal` may make one more request at `now` (else `obs: scrape rejected
    /// (rate_limit)`).
    pub fn try_take(&mut self, principal: &DeviceId, now: u64) -> bool {
        if let Some(slot) = self.slots.iter_mut().find(|s| s.0 == *principal) {
            slot.2 = now;
            return slot.1.try_take(now);
        }
        if self.slots.len() >= OBS_PRINCIPALS {
            if let Some(i) = (0..self.slots.len()).min_by_key(|&i| self.slots[i].2) {
                self.slots.swap_remove(i);
            }
        }
        let mut bucket = TokenBucket::full(OBS_PER_TOKEN_NS, OBS_BURST, now);
        let ok = bucket.try_take(now);
        self.slots.push((*principal, bucket, now));
        ok
    }
}
