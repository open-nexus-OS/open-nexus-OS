// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The mux frame codec over a session's ordered byte stream (RFC-0060 amendment, RFC-0128 §6):
//! `kind:u8 | stream_id:u32 | priority:u8 | tlv_len:u8 | body_len:u16 | tlv[tlv_len] | body[body_len]`,
//! little-endian. Only OPEN may carry TLVs; TLV type 1 is the 22 B trace context. A frame whose header
//! frames cleanly but whose content is refused resets only its stream; a header that cannot be framed
//! poisons the session (the caller closes it). RST's body is empty or one reason byte
//! (`rst_reason`, D2.23).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/trace_ctx.rs; unit tests below (RST reason)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::string::String;
use alloc::vec::Vec;

use super::{
    rst_reason, MuxReject, MuxWireEvent, PriorityClass, StreamId, StreamName,
    MAX_FRAME_PAYLOAD_BYTES, REJECT_BAD_CONTEXT, REJECT_CONTEXT_ON_NON_OPEN, REJECT_FRAME_OVERSIZE,
    REJECT_INVALID_STREAM_NAME, REJECT_MALFORMED_FRAME,
};
use crate::trace_ctx::{TraceContext, CONTEXT_LEN};

pub const FRAME_HEADER_LEN: usize = 9;
/// Bytes of TLVs one frame may carry (one context TLV is 2 + 22).
pub const MAX_TLV_BYTES: usize = 64;
/// The longest frame the codec emits or accepts.
pub const MAX_FRAME_BYTES: usize = FRAME_HEADER_LEN + MAX_TLV_BYTES + MAX_FRAME_PAYLOAD_BYTES;
/// TLV type of the trace context.
pub const TLV_CONTEXT: u8 = 1;

pub const KIND_OPEN: u8 = 1;
pub const KIND_OPEN_ACK: u8 = 2;
pub const KIND_DATA: u8 = 3;
pub const KIND_WINDOW_UPDATE: u8 = 4;
pub const KIND_RST: u8 = 5;
pub const KIND_CLOSE: u8 = 6;

const _: () = assert!(2 + CONTEXT_LEN <= MAX_TLV_BYTES && MAX_TLV_BYTES <= u8::MAX as usize);
const _: () = assert!(super::StreamName::MAX_LEN <= MAX_FRAME_PAYLOAD_BYTES);

/// One step of decoding a byte stream.
#[must_use]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Decoded {
    /// A whole frame: apply `event`, drop `consumed` bytes.
    Frame { event: MuxWireEvent, consumed: usize },
    /// Not yet a whole frame; wait for more bytes.
    Incomplete,
    /// The frame framed cleanly but its content was refused: drop `consumed` bytes and reset the
    /// stream (`MuxHostEndpoint::reset_rejected`); the session continues.
    ResetStream { stream_id: StreamId, priority: PriorityClass, reject: MuxReject, consumed: usize },
}

/// Appends the encoding of `event` to `out`.
pub fn encode_frame(event: &MuxWireEvent, out: &mut Vec<u8>) -> Result<(), MuxReject> {
    let delta_bytes;
    let reason_byte;
    let (kind, stream_id, priority, context, body): (u8, _, _, Option<&TraceContext>, &[u8]) =
        match event {
            MuxWireEvent::Open { stream_id, priority, name, context } => {
                (KIND_OPEN, stream_id, priority, context.as_ref(), name.as_str().as_bytes())
            }
            MuxWireEvent::OpenAck { stream_id, priority } => {
                (KIND_OPEN_ACK, stream_id, priority, None, &[])
            }
            MuxWireEvent::Data { stream_id, priority, payload } => {
                (KIND_DATA, stream_id, priority, None, payload.as_slice())
            }
            MuxWireEvent::WindowUpdate { stream_id, priority, delta } => {
                delta_bytes = delta.to_le_bytes();
                (KIND_WINDOW_UPDATE, stream_id, priority, None, &delta_bytes)
            }
            MuxWireEvent::Rst { stream_id, priority } => (KIND_RST, stream_id, priority, None, &[]),
            MuxWireEvent::RstWithReason { stream_id, priority, reason } => {
                reason_byte = [*reason];
                (KIND_RST, stream_id, priority, None, &reason_byte)
            }
            MuxWireEvent::Close { stream_id, priority } => {
                (KIND_CLOSE, stream_id, priority, None, &[])
            }
        };
    if body.len() > MAX_FRAME_PAYLOAD_BYTES {
        return Err(MuxReject::new(REJECT_FRAME_OVERSIZE));
    }
    let mut tlv = [0u8; 2 + CONTEXT_LEN];
    let mut tlv_len = 0;
    if let Some(ctx) = context {
        tlv[0] = TLV_CONTEXT;
        tlv[1] = CONTEXT_LEN as u8;
        tlv[2..].copy_from_slice(&ctx.encode());
        tlv_len = tlv.len();
    }
    // body ≤ MAX_FRAME_PAYLOAD_BYTES ≤ u16::MAX (checked above).
    let body_len = u16::try_from(body.len()).map_err(|_| MuxReject::new(REJECT_FRAME_OVERSIZE))?;
    out.reserve(FRAME_HEADER_LEN + tlv_len + body.len());
    out.push(kind);
    out.extend_from_slice(&stream_id.get().to_le_bytes());
    out.push(priority.get());
    out.push(tlv_len as u8);
    out.extend_from_slice(&body_len.to_le_bytes());
    out.extend_from_slice(&tlv[..tlv_len]);
    out.extend_from_slice(body);
    Ok(())
}

/// Decodes the frame at the start of `buf`. `Err`: the header cannot be framed (unknown kind, stream 0,
/// priority > 7, TLV area or body over its bound) — the session must close.
pub fn decode_frame(buf: &[u8]) -> Result<Decoded, MuxReject> {
    let Some(hdr) = buf.get(..FRAME_HEADER_LEN) else {
        return Ok(Decoded::Incomplete);
    };
    let malformed = || MuxReject::new(REJECT_MALFORMED_FRAME);
    let kind = hdr[0];
    if !(KIND_OPEN..=KIND_CLOSE).contains(&kind) {
        return Err(malformed());
    }
    let stream_id = StreamId::new(u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]))
        .ok_or_else(malformed)?;
    let priority = PriorityClass::new(hdr[5]).ok_or_else(malformed)?;
    let tlv_len = hdr[6] as usize;
    let body_len = u16::from_le_bytes([hdr[7], hdr[8]]) as usize;
    if tlv_len > MAX_TLV_BYTES {
        return Err(malformed());
    }
    if body_len > MAX_FRAME_PAYLOAD_BYTES {
        return Err(MuxReject::new(REJECT_FRAME_OVERSIZE));
    }
    let consumed = FRAME_HEADER_LEN + tlv_len + body_len;
    let Some(frame) = buf.get(..consumed) else {
        return Ok(Decoded::Incomplete);
    };
    let tlv = &frame[FRAME_HEADER_LEN..FRAME_HEADER_LEN + tlv_len];
    let body = &frame[FRAME_HEADER_LEN + tlv_len..];
    let reset = |label| {
        Ok(Decoded::ResetStream { stream_id, priority, reject: MuxReject::new(label), consumed })
    };
    if kind != KIND_OPEN && !tlv.is_empty() {
        return reset(REJECT_CONTEXT_ON_NON_OPEN);
    }
    let event = match kind {
        KIND_OPEN => {
            let context = match open_context(tlv) {
                Ok(c) => c,
                Err(label) => return reset(label),
            };
            let Ok(name) = core::str::from_utf8(body) else {
                return reset(REJECT_INVALID_STREAM_NAME);
            };
            let Ok(name) = StreamName::new(String::from(name)) else {
                return reset(REJECT_INVALID_STREAM_NAME);
            };
            MuxWireEvent::Open { stream_id, priority, name, context }
        }
        KIND_DATA => MuxWireEvent::Data { stream_id, priority, payload: body.to_vec() },
        KIND_WINDOW_UPDATE => {
            let Ok(d) = <[u8; 8]>::try_from(body) else {
                return reset(REJECT_MALFORMED_FRAME);
            };
            MuxWireEvent::WindowUpdate { stream_id, priority, delta: i64::from_le_bytes(d) }
        }
        // RST: an empty body or one reason byte; a code outside 1..=MAX is unspecified.
        KIND_RST => match body {
            [] => MuxWireEvent::Rst { stream_id, priority },
            [reason] if (1..=rst_reason::MAX).contains(reason) => {
                MuxWireEvent::RstWithReason { stream_id, priority, reason: *reason }
            }
            [_] => MuxWireEvent::Rst { stream_id, priority },
            _ => return reset(REJECT_MALFORMED_FRAME),
        },
        _ if !body.is_empty() => return reset(REJECT_MALFORMED_FRAME),
        KIND_OPEN_ACK => MuxWireEvent::OpenAck { stream_id, priority },
        _ => MuxWireEvent::Close { stream_id, priority },
    };
    Ok(Decoded::Frame { event, consumed })
}

/// Walks OPEN's TLV area: unknown types are skipped; a truncated entry, a second context, or a context
/// of bad length is refused; a context of an unknown version is ignored.
fn open_context(mut tlv: &[u8]) -> Result<Option<TraceContext>, &'static str> {
    let mut context = None;
    let mut seen = false;
    while let [ty, len, rest @ ..] = tlv {
        let len = *len as usize;
        let Some(value) = rest.get(..len) else {
            return Err(REJECT_BAD_CONTEXT);
        };
        if *ty == TLV_CONTEXT {
            if seen {
                return Err(REJECT_BAD_CONTEXT);
            }
            seen = true;
            context = TraceContext::decode(value).map_err(|_| REJECT_BAD_CONTEXT)?;
        }
        tlv = &rest[len..];
    }
    if !tlv.is_empty() {
        return Err(REJECT_BAD_CONTEXT);
    }
    Ok(context)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(n: u32) -> StreamId {
        StreamId::new(n).unwrap()
    }

    fn pri(n: u8) -> PriorityClass {
        PriorityClass::new(n).unwrap()
    }

    fn roundtrip(event: &MuxWireEvent) -> Decoded {
        let mut bytes = Vec::new();
        encode_frame(event, &mut bytes).unwrap();
        decode_frame(&bytes).unwrap()
    }

    #[test]
    fn rst_carries_its_reason_and_the_reasonless_form_stays() {
        for reason in 1..=rst_reason::MAX {
            let ev = MuxWireEvent::RstWithReason { stream_id: sid(3), priority: pri(2), reason };
            assert_eq!(
                roundtrip(&ev),
                Decoded::Frame { event: ev, consumed: FRAME_HEADER_LEN + 1 }
            );
        }
        let ev = MuxWireEvent::Rst { stream_id: sid(3), priority: pri(2) };
        assert_eq!(roundtrip(&ev), Decoded::Frame { event: ev, consumed: FRAME_HEADER_LEN });
        assert_eq!(rst_reason::label(rst_reason::ACL), "acl");
        assert_eq!(rst_reason::label(rst_reason::RATE_LIMIT), "rate_limit");
        assert_eq!(rst_reason::label(200), "unspecified");
    }

    #[test]
    fn a_refused_stream_reaches_the_opener_with_its_reason() {
        use crate::mux_v2::{MuxHostEndpoint, StreamState, WindowCredit};
        let mut opener = MuxHostEndpoint::new_authenticated();
        let mut server = MuxHostEndpoint::new_authenticated();
        let name = StreamName::new("obs/logs#1").unwrap();
        opener.open_stream(sid(1), pri(1), name, WindowCredit::new(4096)).unwrap();
        for ev in opener.drain_outbound() {
            let _ = server.ingest(ev).unwrap();
        }
        let accepted = server.accept_stream().unwrap();
        let _ = server
            .reset_stream_with_reason(accepted.stream_id, accepted.priority, rst_reason::ACL)
            .unwrap();
        for ev in server.drain_outbound() {
            let mut bytes = Vec::new();
            encode_frame(&ev, &mut bytes).unwrap();
            let Decoded::Frame { event, .. } = decode_frame(&bytes).unwrap() else { panic!() };
            let _ = opener.ingest(event).unwrap();
        }
        assert_eq!(opener.stream_state(sid(1)), Some(StreamState::Reset));
        assert_eq!(opener.reset_reason(sid(1)), Some(rst_reason::ACL));
        opener.release_stream(sid(1)).unwrap();
        assert_eq!(opener.reset_reason(sid(1)), None);
    }

    /// Moves every queued frame of `from` through the codec into `to`.
    fn carry(from: &mut crate::mux_v2::MuxHostEndpoint, to: &mut crate::mux_v2::MuxHostEndpoint) {
        for ev in from.drain_outbound() {
            let mut bytes = Vec::new();
            encode_frame(&ev, &mut bytes).unwrap();
            let Decoded::Frame { event, .. } = decode_frame(&bytes).unwrap() else { panic!() };
            // Every frame of a clean exchange must be taken: a swallowed reject here hid the
            // OPEN-ACK that arrived after the opener's FIN (2-VM lane, 2026-12-11).
            let _outcome = to.ingest(event).expect("a frame of a clean exchange is taken");
        }
    }

    #[test]
    fn request_answer_streams_give_both_session_pools_back() {
        use crate::mux_v2::{MuxHostEndpoint, WindowCredit, MAX_SESSION_CREDIT};
        let mut a = MuxHostEndpoint::new_authenticated();
        let mut b = MuxHostEndpoint::new_authenticated();
        let mut buf = [0u8; 8192];
        for n in 0..64u32 {
            let s = sid(2 * n + 1);
            let name = StreamName::new(alloc::format!("obs/logs#{n:x}")).unwrap();
            a.open_stream(s, pri(1), name, WindowCredit::new(65_536)).unwrap();
            let _ = a.send_data(s, pri(1), &[7u8; 1024]).unwrap();
            let _ = a.close_stream(s, pri(1)).unwrap();
            carry(&mut a, &mut b);
            let acc = b.accept_stream().unwrap();
            assert_eq!(b.read(acc.stream_id, &mut buf).unwrap(), 1024);
            let _ = b.send_data(acc.stream_id, acc.priority, &[9u8; 4096]).unwrap();
            let _ = b.close_stream(acc.stream_id, acc.priority).unwrap();
            carry(&mut b, &mut a);
            b.release_stream(acc.stream_id).unwrap();
            assert_eq!(a.read(s, &mut buf).unwrap(), 4096);
            carry(&mut a, &mut b);
            a.release_stream(s).unwrap();
        }
        // 64 KiB of requests and 256 KiB of answers later, neither pool leaked a byte.
        assert_eq!(a.session_credit().as_u32(), MAX_SESSION_CREDIT);
        assert_eq!(b.session_credit().as_u32(), MAX_SESSION_CREDIT);
    }

    #[test]
    fn test_reject_rst_reason_out_of_range_or_too_long() {
        // An undefined code is bounded to the reason-less form, never passed on.
        for code in [0u8, rst_reason::MAX + 1, u8::MAX] {
            let bytes = [KIND_RST, 7, 0, 0, 0, 1, 0, 1, 0, code];
            assert_eq!(
                decode_frame(&bytes).unwrap(),
                Decoded::Frame {
                    event: MuxWireEvent::Rst { stream_id: sid(7), priority: pri(1) },
                    consumed: FRAME_HEADER_LEN + 1,
                }
            );
        }
        // Two body bytes: the stream resets, the session continues.
        let bytes = [KIND_RST, 7, 0, 0, 0, 1, 0, 2, 0, 2, 2];
        assert!(matches!(
            decode_frame(&bytes).unwrap(),
            Decoded::ResetStream { reject, .. } if reject.label() == REJECT_MALFORMED_FRAME
        ));
    }
}
