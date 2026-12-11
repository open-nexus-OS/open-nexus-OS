// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: metricsd `OP_SNAPSHOT` wire (RFC-0128 D2.22, TASK-0040 P1): the one read op of
//! metricsd — a bounded, read-only page of its series for the bus's `obs/metrics` deputy.
//! Request `[M,T,1,OP_SNAPSHOT, nonce:u32le, cursor:u32le, max:u8]` (exactly 13 bytes,
//! `1 <= max <= 16`); answer `[M,T,1,OP_SNAPSHOT|0x80, status, nonce:u32le, next_cursor:u32le,
//! count:u8, count × {kind:u8, name_len:u8, name, labels_len:u8, labels, value:u64le}]`, at
//! most 4096 bytes. `kind`: 1 counter, 2 gauge (i64 bits), 3 histogram (its count). The cursor
//! is the index of the next series; a page with no series ends the snapshot.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (round trip, bounds, malformed rejects)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use super::{
    DecodeError, EncodeError, MAGIC0, MAGIC1, MAX_LABELS_LEN, MAX_METRIC_NAME_LEN, VERSION,
};

/// Snapshot operation (read-only).
pub const OP_SNAPSHOT: u8 = 7;
/// Series per page at most.
pub const SNAPSHOT_MAX_SERIES: usize = 16;
/// An encoded answer is at most this long.
pub const SNAPSHOT_PAGE_MAX: usize = 4096;
/// Answer status: the sender is not a declared snapshot reader (deny by default).
pub const STATUS_DENIED: u8 = 5;
/// Series kinds on the wire.
pub const KIND_COUNTER: u8 = 1;
pub const KIND_GAUGE: u8 = 2;
pub const KIND_HISTOGRAM: u8 = 3;

const REQUEST_LEN: usize = 13;
const RESPONSE_HEADER: usize = 4 + 1 + 4 + 4 + 1;
const SERIES_FIXED: usize = 1 + 1 + 1 + 8;

// Sixteen series of the largest shape always fit one page.
const _: () = assert!(
    RESPONSE_HEADER + SNAPSHOT_MAX_SERIES * (SERIES_FIXED + MAX_METRIC_NAME_LEN + MAX_LABELS_LEN)
        <= SNAPSHOT_PAGE_MAX
);
// Both lengths travel as one byte.
const _: () = assert!(MAX_METRIC_NAME_LEN <= u8::MAX as usize);
const _: () = assert!(MAX_LABELS_LEN <= u8::MAX as usize);

/// A decoded snapshot request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotRequest {
    pub nonce: u32,
    pub cursor: u32,
    pub max: u8,
}

/// One series as the answer carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotSeries {
    pub kind: u8,
    pub name: Vec<u8>,
    pub labels: Vec<u8>,
    pub value: u64,
}

impl SnapshotSeries {
    /// Bytes this series occupies in an answer.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        SERIES_FIXED + self.name.len() + self.labels.len()
    }

    fn fits(&self) -> bool {
        self.name.len() <= MAX_METRIC_NAME_LEN && self.labels.len() <= MAX_LABELS_LEN
    }
}

/// A decoded snapshot answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotPage {
    pub status: u8,
    pub next_cursor: u32,
    pub series: Vec<SnapshotSeries>,
}

/// Encodes a snapshot request; `max` must be `1..=16`.
pub fn encode_snapshot_request(nonce: u32, cursor: u32, max: u8) -> Result<Vec<u8>, EncodeError> {
    if max == 0 || max as usize > SNAPSHOT_MAX_SERIES {
        return Err(EncodeError::OverLimit);
    }
    let mut out = Vec::with_capacity(REQUEST_LEN);
    out.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, OP_SNAPSHOT]);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&cursor.to_le_bytes());
    out.push(max);
    Ok(out)
}

/// Decodes a snapshot request: the exact length, `1 <= max <= 16`.
pub fn decode_snapshot_request(frame: &[u8]) -> Result<SnapshotRequest, DecodeError> {
    if frame.len() < 4 || frame[0] != MAGIC0 || frame[1] != MAGIC1 || frame[3] != OP_SNAPSHOT {
        return Err(DecodeError::Malformed);
    }
    if frame[2] != VERSION {
        return Err(DecodeError::Unsupported);
    }
    let Ok(f) = <&[u8; REQUEST_LEN]>::try_from(frame) else {
        return Err(DecodeError::Malformed);
    };
    let max = f[12];
    if max == 0 {
        return Err(DecodeError::Malformed);
    }
    if max as usize > SNAPSHOT_MAX_SERIES {
        return Err(DecodeError::OverLimit);
    }
    Ok(SnapshotRequest {
        nonce: u32::from_le_bytes([f[4], f[5], f[6], f[7]]),
        cursor: u32::from_le_bytes([f[8], f[9], f[10], f[11]]),
        max,
    })
}

/// Encodes an answer. `OverLimit` for more than 16 series, a field over its bound, or a page
/// over 4096 bytes (the builder never produces one).
pub fn encode_snapshot_response(
    nonce: u32,
    status: u8,
    next_cursor: u32,
    series: &[SnapshotSeries],
) -> Result<Vec<u8>, EncodeError> {
    if series.len() > SNAPSHOT_MAX_SERIES || !series.iter().all(SnapshotSeries::fits) {
        return Err(EncodeError::OverLimit);
    }
    let len = RESPONSE_HEADER + series.iter().map(SnapshotSeries::encoded_len).sum::<usize>();
    if len > SNAPSHOT_PAGE_MAX {
        return Err(EncodeError::OverLimit);
    }
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&[MAGIC0, MAGIC1, VERSION, OP_SNAPSHOT | 0x80, status]);
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&next_cursor.to_le_bytes());
    out.push(series.len() as u8);
    for s in series {
        out.push(s.kind);
        out.push(s.name.len() as u8);
        out.extend_from_slice(&s.name);
        out.push(s.labels.len() as u8);
        out.extend_from_slice(&s.labels);
        out.extend_from_slice(&s.value.to_le_bytes());
    }
    Ok(out)
}

/// Decodes an answer for the request `expected_nonce`; every length is checked before a slice.
pub fn decode_snapshot_response(
    frame: &[u8],
    expected_nonce: u32,
) -> Result<SnapshotPage, DecodeError> {
    if frame.len() > SNAPSHOT_PAGE_MAX {
        return Err(DecodeError::OverLimit);
    }
    let Some(hdr) = frame.get(..RESPONSE_HEADER) else {
        return Err(DecodeError::Malformed);
    };
    if hdr[0] != MAGIC0 || hdr[1] != MAGIC1 || hdr[2] != VERSION || hdr[3] != OP_SNAPSHOT | 0x80 {
        return Err(DecodeError::Malformed);
    }
    if u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) != expected_nonce {
        return Err(DecodeError::Malformed);
    }
    let status = hdr[4];
    let next_cursor = u32::from_le_bytes([hdr[9], hdr[10], hdr[11], hdr[12]]);
    let count = hdr[13] as usize;
    if count > SNAPSHOT_MAX_SERIES {
        return Err(DecodeError::OverLimit);
    }
    let mut rest = &frame[RESPONSE_HEADER..];
    let mut series = Vec::with_capacity(count);
    for _ in 0..count {
        let (&kind, r) = rest.split_first().ok_or(DecodeError::Malformed)?;
        let (name, r) = field(r, MAX_METRIC_NAME_LEN)?;
        let (labels, r) = field(r, MAX_LABELS_LEN)?;
        let (value, r) = r.split_first_chunk::<8>().ok_or(DecodeError::Malformed)?;
        rest = r;
        series.push(SnapshotSeries {
            kind,
            name: name.to_vec(),
            labels: labels.to_vec(),
            value: u64::from_le_bytes(*value),
        });
    }
    if !rest.is_empty() {
        return Err(DecodeError::Malformed);
    }
    Ok(SnapshotPage { status, next_cursor, series })
}

fn field(bytes: &[u8], max: usize) -> Result<(&[u8], &[u8]), DecodeError> {
    let (&len, rest) = bytes.split_first().ok_or(DecodeError::Malformed)?;
    let len = len as usize;
    if len > max {
        return Err(DecodeError::OverLimit);
    }
    if rest.len() < len {
        return Err(DecodeError::Malformed);
    }
    Ok(rest.split_at(len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(kind: u8, name: &[u8], labels: &[u8], value: u64) -> SnapshotSeries {
        SnapshotSeries { kind, name: name.to_vec(), labels: labels.to_vec(), value }
    }

    #[test]
    fn request_and_answer_round_trip() {
        let req = encode_snapshot_request(9, 3, 16).unwrap();
        assert_eq!(
            decode_snapshot_request(&req),
            Ok(SnapshotRequest { nonce: 9, cursor: 3, max: 16 })
        );
        let page = vec![
            series(KIND_COUNTER, b"dsoftbusd.session.ok", b"svc=dsoftbusd\n", 2),
            series(KIND_GAUGE, b"g", b"", (-5i64) as u64),
        ];
        let bytes = encode_snapshot_response(9, 0, 5, &page).unwrap();
        let got = decode_snapshot_response(&bytes, 9).unwrap();
        assert_eq!(got, SnapshotPage { status: 0, next_cursor: 5, series: page });
        assert_eq!(decode_snapshot_response(&bytes, 10), Err(DecodeError::Malformed));
    }

    #[test]
    fn test_reject_snapshot_request_malformed_or_over_limit() {
        assert_eq!(encode_snapshot_request(1, 0, 0), Err(EncodeError::OverLimit));
        assert_eq!(encode_snapshot_request(1, 0, 17), Err(EncodeError::OverLimit));
        let mut req = encode_snapshot_request(1, 0, 4).unwrap();
        req[12] = 17;
        assert_eq!(decode_snapshot_request(&req), Err(DecodeError::OverLimit));
        req[12] = 0;
        assert_eq!(decode_snapshot_request(&req), Err(DecodeError::Malformed));
        req[12] = 4;
        req.push(0);
        assert_eq!(decode_snapshot_request(&req), Err(DecodeError::Malformed));
        assert_eq!(decode_snapshot_request(&req[..12]), Err(DecodeError::Malformed));
    }

    #[test]
    fn test_reject_snapshot_answer_truncated_or_oversized() {
        let page = vec![series(KIND_COUNTER, b"n", b"l", 1)];
        let bytes = encode_snapshot_response(1, 0, 1, &page).unwrap();
        for cut in 0..bytes.len() {
            assert!(decode_snapshot_response(&bytes[..cut], 1).is_err());
        }
        let too_many: Vec<_> = (0..17).map(|_| series(KIND_COUNTER, b"n", b"", 0)).collect();
        assert_eq!(encode_snapshot_response(1, 0, 0, &too_many), Err(EncodeError::OverLimit));
        let long_name = series(KIND_COUNTER, &[b'x'; MAX_METRIC_NAME_LEN + 1], b"", 0);
        assert_eq!(encode_snapshot_response(1, 0, 0, &[long_name]), Err(EncodeError::OverLimit));
        let mut lying = encode_snapshot_response(1, 0, 0, &[]).unwrap();
        lying[13] = 17;
        assert_eq!(decode_snapshot_response(&lying, 1), Err(DecodeError::OverLimit));
    }
}
