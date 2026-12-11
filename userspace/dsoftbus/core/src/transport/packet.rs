// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: QUIC-v2 wire codec (RFC-0128 §3): the 12 B header `{'Q','D',2,type,dcid,pn}` and the
//! frames DATA / ACK / PING / CLOSE inside a PROTECTED packet. Bounded parse with typed rejects,
//! no panics on peer input; encoders refuse what does not fit one 1200 B datagram.
//! All integers are big-endian.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/quic_v2_rejects.rs, unit tests below
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::session::ConnectionId;
use super::{Reject, HEADER_LEN, MAX_ACK_RANGES, MAX_DATAGRAM, MAX_PLAINTEXT};

pub const MAGIC: [u8; 2] = *b"QD";
pub const VERSION: u8 = 2;
const VERSION_1: u8 = 1;

pub const FRAME_DATA: u8 = 0x01;
pub const FRAME_ACK: u8 = 0x02;
pub const FRAME_PING: u8 = 0x03;
pub const FRAME_CLOSE: u8 = 0x04;

/// `type:u8, off:u32, len:u16`.
pub const DATA_FRAME_OVERHEAD: usize = 7;
/// The largest DATA payload of one packet (a packet without an ACK frame).
pub const MAX_DATA_PAYLOAD: usize = MAX_PLAINTEXT - DATA_FRAME_OVERHEAD;
/// `type:u8, largest:u32, delay_us:u16, first:u16, count:u8`.
pub const ACK_FRAME_FIXED: usize = 10;
/// One `(gap:u16, len:u16)` entry.
pub const ACK_RANGE_LEN: usize = 4;
pub const ACK_FRAME_MAX: usize = ACK_FRAME_FIXED + MAX_ACK_RANGES * ACK_RANGE_LEN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketType {
    Msg1 = 1,
    Msg2 = 2,
    Msg3 = 3,
    Protected = 4,
}

impl PacketType {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Msg1),
            2 => Some(Self::Msg2),
            3 => Some(Self::Msg3),
            4 => Some(Self::Protected),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: PacketType,
    pub dcid: ConnectionId,
    pub pn: u32,
}

impl Header {
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        h[0] = MAGIC[0];
        h[1] = MAGIC[1];
        h[2] = VERSION;
        h[3] = self.kind as u8;
        h[4..8].copy_from_slice(&self.dcid.0.to_be_bytes());
        h[8..12].copy_from_slice(&self.pn.to_be_bytes());
        h
    }

    /// Parses a whole datagram: (header, its 12 raw bytes = the AEAD's associated data, body).
    pub fn parse(datagram: &[u8]) -> Result<(Header, [u8; HEADER_LEN], &[u8]), Reject> {
        if datagram.len() > MAX_DATAGRAM {
            return Err(Reject::Oversize);
        }
        let (raw, body) = datagram.split_first_chunk::<HEADER_LEN>().ok_or(Reject::Truncated)?;
        if raw[0..2] != MAGIC {
            return Err(Reject::BadMagic);
        }
        match raw[2] {
            VERSION => {}
            VERSION_1 => return Err(Reject::Version1),
            _ => return Err(Reject::BadVersion),
        }
        let kind = PacketType::from_u8(raw[3]).ok_or(Reject::BadType)?;
        let dcid = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let pn = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
        Ok((Header { kind, dcid: ConnectionId(dcid), pn }, *raw, body))
    }
}

/// Writes an unprotected handshake datagram (`MSG1/2/3`): header ‖ Noise message.
pub fn encode_handshake(
    header: &Header,
    payload: &[u8],
    out: &mut [u8; MAX_DATAGRAM],
) -> Result<usize, Reject> {
    if header.kind == PacketType::Protected {
        return Err(Reject::BadType);
    }
    let len = HEADER_LEN + payload.len();
    if len > MAX_DATAGRAM {
        return Err(Reject::PayloadTooLarge);
    }
    out[..HEADER_LEN].copy_from_slice(&header.encode());
    out[HEADER_LEN..len].copy_from_slice(payload);
    Ok(len)
}

/// One inclusive packet-number interval `[lo, hi]` of an ACK frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnRange {
    pub lo: u32,
    pub hi: u32,
}

/// A decoded ACK: `count` intervals, descending, disjoint and non-adjacent; `ranges[0].hi` is the
/// largest acknowledged packet number. Built only by the parser (validated) or from intervals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AckFrame {
    pub delay_us: u16,
    ranges: [PnRange; MAX_ACK_RANGES + 1],
    count: usize,
}

impl AckFrame {
    /// Builds an ACK from descending, disjoint, non-adjacent intervals. Intervals whose gap or
    /// length does not fit the wire's u16 fields end the list (older ranges are forgotten), as do
    /// intervals past `MAX_ACK_RANGES + 1`. `None` if `intervals` is empty or not well-formed.
    pub fn from_intervals(delay_us: u16, intervals: &[PnRange]) -> Option<Self> {
        let first = intervals.first()?;
        let mut out = Self { delay_us, ranges: [PnRange::default(); MAX_ACK_RANGES + 1], count: 0 };
        let mut prev_lo = first.hi;
        for (i, r) in intervals.iter().take(MAX_ACK_RANGES + 1).enumerate() {
            if r.lo > r.hi {
                return None;
            }
            let mut lo = r.lo;
            if i > 0 {
                // gap = prev_lo - hi - 2 must be representable and non-negative.
                let gap = prev_lo.checked_sub(r.hi).and_then(|d| d.checked_sub(2))?;
                if gap > u32::from(u16::MAX) {
                    break;
                }
            }
            let clamped = r.hi - lo > u32::from(u16::MAX);
            if clamped {
                lo = r.hi - u32::from(u16::MAX);
            }
            out.ranges[i] = PnRange { lo, hi: r.hi };
            out.count = i + 1;
            prev_lo = lo;
            if clamped {
                break;
            }
        }
        Some(out)
    }

    pub fn largest(&self) -> u32 {
        self.ranges[0].hi
    }

    /// The acknowledged intervals, largest first.
    pub fn ranges(&self) -> &[PnRange] {
        &self.ranges[..self.count]
    }

    pub fn encoded_len(&self) -> usize {
        ACK_FRAME_FIXED + (self.count.saturating_sub(1)) * ACK_RANGE_LEN
    }

    fn encode(&self, out: &mut [u8]) -> Result<usize, Reject> {
        let len = self.encoded_len();
        let out = out.get_mut(..len).ok_or(Reject::PayloadTooLarge)?;
        let first = self.ranges[0];
        out[0] = FRAME_ACK;
        out[1..5].copy_from_slice(&first.hi.to_be_bytes());
        out[5..7].copy_from_slice(&self.delay_us.to_be_bytes());
        out[7..9].copy_from_slice(&u16_of(first.hi - first.lo).to_be_bytes());
        out[9] = (self.count - 1) as u8;
        let mut prev_lo = first.lo;
        let mut pos = ACK_FRAME_FIXED;
        for r in &self.ranges[1..self.count] {
            let gap = u16_of(prev_lo - r.hi - 2);
            out[pos..pos + 2].copy_from_slice(&gap.to_be_bytes());
            out[pos + 2..pos + 4].copy_from_slice(&u16_of(r.hi - r.lo).to_be_bytes());
            pos += ACK_RANGE_LEN;
            prev_lo = r.lo;
        }
        Ok(len)
    }
}

/// Every value passed here was bounded by `from_intervals`; saturate rather than wrap.
fn u16_of(v: u32) -> u16 {
    u16::try_from(v).unwrap_or(u16::MAX)
}

/// A frame of a PROTECTED packet's plaintext.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Data { off: u32, bytes: &'a [u8] },
    Ack(AckFrame),
    Ping,
    Close { code: u8 },
}

/// Writes a DATA frame. Refuses an empty payload or one larger than `MAX_DATA_PAYLOAD`.
pub fn encode_data(off: u32, bytes: &[u8], out: &mut [u8]) -> Result<usize, Reject> {
    if bytes.is_empty() || bytes.len() > MAX_DATA_PAYLOAD {
        return Err(Reject::PayloadTooLarge);
    }
    if u64::from(off) + bytes.len() as u64 > super::STREAM_LIMIT {
        return Err(Reject::PayloadTooLarge);
    }
    let len = DATA_FRAME_OVERHEAD + bytes.len();
    let out = out.get_mut(..len).ok_or(Reject::PayloadTooLarge)?;
    out[0] = FRAME_DATA;
    out[1..5].copy_from_slice(&off.to_be_bytes());
    out[5..7].copy_from_slice(&(bytes.len() as u16).to_be_bytes());
    out[7..].copy_from_slice(bytes);
    Ok(len)
}

pub fn encode_ack(ack: &AckFrame, out: &mut [u8]) -> Result<usize, Reject> {
    ack.encode(out)
}

pub fn encode_ping(out: &mut [u8]) -> Result<usize, Reject> {
    let b = out.first_mut().ok_or(Reject::PayloadTooLarge)?;
    *b = FRAME_PING;
    Ok(1)
}

pub fn encode_close(code: u8, out: &mut [u8]) -> Result<usize, Reject> {
    let out = out.get_mut(..2).ok_or(Reject::PayloadTooLarge)?;
    out[0] = FRAME_CLOSE;
    out[1] = code;
    Ok(2)
}

/// Iterates the frames of a plaintext. Yields `Err` once on the first malformed frame, then ends.
pub struct FrameReader<'a> {
    buf: &'a [u8],
    failed: bool,
}

impl<'a> FrameReader<'a> {
    pub fn new(plaintext: &'a [u8]) -> Self {
        Self { buf: plaintext, failed: false }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Reject> {
        if self.buf.len() < n {
            return Err(Reject::Truncated);
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    fn u16(&mut self) -> Result<u16, Reject> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, Reject> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn next_frame(&mut self) -> Result<Frame<'a>, Reject> {
        let kind = self.take(1)?[0];
        match kind {
            FRAME_DATA => {
                let off = self.u32()?;
                let len = usize::from(self.u16()?);
                if len == 0 || len > MAX_DATA_PAYLOAD {
                    return Err(Reject::MalformedFrame);
                }
                if u64::from(off) + len as u64 > super::STREAM_LIMIT {
                    return Err(Reject::MalformedFrame);
                }
                let bytes = self.take(len)?;
                Ok(Frame::Data { off, bytes })
            }
            FRAME_ACK => self.ack().map(Frame::Ack),
            FRAME_PING => Ok(Frame::Ping),
            FRAME_CLOSE => Ok(Frame::Close { code: self.take(1)?[0] }),
            _ => Err(Reject::MalformedFrame),
        }
    }

    fn ack(&mut self) -> Result<AckFrame, Reject> {
        let largest = self.u32()?;
        let delay_us = self.u16()?;
        let first = u32::from(self.u16()?);
        let count = usize::from(self.take(1)?[0]);
        if count > MAX_ACK_RANGES {
            return Err(Reject::AckRangeOverflow);
        }
        let lo = largest.checked_sub(first).ok_or(Reject::MalformedFrame)?;
        let mut frame = AckFrame {
            delay_us,
            ranges: [PnRange::default(); MAX_ACK_RANGES + 1],
            count: count + 1,
        };
        frame.ranges[0] = PnRange { lo, hi: largest };
        let mut prev_lo = lo;
        for slot in &mut frame.ranges[1..=count] {
            let gap = u32::from(self.u16()?);
            let len = u32::from(self.u16()?);
            let hi = prev_lo
                .checked_sub(gap)
                .and_then(|v| v.checked_sub(2))
                .ok_or(Reject::MalformedFrame)?;
            let lo = hi.checked_sub(len).ok_or(Reject::MalformedFrame)?;
            *slot = PnRange { lo, hi };
            prev_lo = lo;
        }
        Ok(frame)
    }
}

impl<'a> Iterator for FrameReader<'a> {
    type Item = Result<Frame<'a>, Reject>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.buf.is_empty() {
            return None;
        }
        let r = self.next_frame();
        if r.is_err() {
            self.failed = true;
        }
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_round_trip_keeps_intervals() {
        let iv =
            [PnRange { lo: 90, hi: 100 }, PnRange { lo: 50, hi: 80 }, PnRange { lo: 10, hi: 10 }];
        let ack = AckFrame::from_intervals(7, &iv).unwrap();
        let mut buf = [0u8; 64];
        let n = encode_ack(&ack, &mut buf).unwrap();
        assert_eq!(n, ACK_FRAME_FIXED + 2 * ACK_RANGE_LEN);
        let mut r = FrameReader::new(&buf[..n]);
        match r.next() {
            Some(Ok(Frame::Ack(a))) => {
                assert_eq!(a.ranges(), &iv);
                assert_eq!(a.delay_us, 7);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(r.next().is_none());
    }

    #[test]
    fn ack_range_underflow_is_malformed() {
        // largest 1, first 5 → lo would be negative.
        let buf = [FRAME_ACK, 0, 0, 0, 1, 0, 0, 0, 5, 0];
        assert_eq!(FrameReader::new(&buf).next(), Some(Err(Reject::MalformedFrame)));
    }

    #[test]
    fn data_round_trip() {
        let mut buf = [0u8; 32];
        let n = encode_data(5, b"abc", &mut buf).unwrap();
        assert_eq!(
            FrameReader::new(&buf[..n]).next(),
            Some(Ok(Frame::Data { off: 5, bytes: b"abc" }))
        );
    }
}
