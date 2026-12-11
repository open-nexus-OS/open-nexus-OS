// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Host proofs for the cross-node trace context (TASK-0038 P1, RFC-0128 §6): the 22 B codec,
//! OPEN carries the context through the mux wire, parent → child across a hop, propagation between two
//! in-process bus sessions over a lossy link, edge sampling, and the context rejects.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 7 tests
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use dsoftbus_core::mux_v2::wire::{
    self, Decoded, FRAME_HEADER_LEN, KIND_DATA, KIND_OPEN, TLV_CONTEXT,
};
use dsoftbus_core::mux_v2::{
    MuxHostEndpoint, MuxWireEvent, PriorityClass, StreamId, StreamName, StreamState, WindowCredit,
    REJECT_BAD_CONTEXT, REJECT_CONTEXT_ON_NON_OPEN,
};
use dsoftbus_core::trace_ctx::{
    edge_samples, root_node_of, ContextReject, SpanId, TraceContext, TraceId, CONTEXT_LEN,
};
use dsoftbus_core::transport::{ConnectionId, Identity, Session, MAX_DATAGRAM, MS};
use nexus_noise_xk::StaticKeypair;

const NODE_A: &str = "0123456789abcdef0123456789abcdef";

fn sid(n: u32) -> StreamId {
    StreamId::new(n).expect("stream id")
}

fn pri(n: u8) -> PriorityClass {
    PriorityClass::new(n).expect("priority")
}

/// A raw frame: header + TLV area + body, built by hand to reach the decoder's refusals.
fn raw_frame(kind: u8, stream: u32, tlv: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&stream.to_le_bytes());
    out.push(0);
    out.push(tlv.len() as u8);
    out.extend_from_slice(&(body.len() as u16).to_le_bytes());
    out.extend_from_slice(tlv);
    out.extend_from_slice(body);
    out
}

fn context_tlv(value: &[u8]) -> Vec<u8> {
    let mut tlv = vec![TLV_CONTEXT, value.len() as u8];
    tlv.extend_from_slice(value);
    tlv
}

fn decode_whole(bytes: &[u8]) -> MuxWireEvent {
    match wire::decode_frame(bytes).expect("frames") {
        Decoded::Frame { event, consumed } => {
            assert_eq!(consumed, bytes.len());
            event
        }
        other => panic!("expected a frame, got {other:?}"),
    }
}

#[test]
fn context_codec_round_trips_22_bytes() {
    let ctx =
        TraceContext::start_at_edge(NODE_A, TraceId(0x1122_3344_5566_7788), SpanId(42), false);
    let bytes = ctx.encode();
    assert_eq!(bytes.len(), CONTEXT_LEN);
    assert_eq!(CONTEXT_LEN, 22);
    assert_eq!(bytes[0], 1, "version 1");
    assert_eq!(&bytes[2..6], &root_node_of(NODE_A).to_le_bytes());
    assert_eq!(&bytes[6..14], &0x1122_3344_5566_7788u64.to_le_bytes());
    assert_eq!(&bytes[14..22], &42u64.to_le_bytes());
    assert_eq!(TraceContext::decode(&bytes), Ok(Some(ctx)));
    // FNV-1a 32 reference vectors.
    assert_eq!(dsoftbus_core::trace_ctx::fnv1a32(b""), 0x811c_9dc5);
    assert_eq!(dsoftbus_core::trace_ctx::fnv1a32(b"a"), 0xe40c_292c);
}

#[test]
fn unknown_context_version_is_ignored() {
    let mut v2 =
        TraceContext::start_at_edge(NODE_A, TraceId(8), SpanId(1), false).encode().to_vec();
    v2[0] = 2;
    assert_eq!(TraceContext::decode(&v2), Ok(None));
    v2.push(0xee); // another length is fine for an unknown version
    assert_eq!(TraceContext::decode(&v2), Ok(None));
    let frame = raw_frame(KIND_OPEN, 3, &context_tlv(&v2), b"obs/logs");
    match decode_whole(&frame) {
        MuxWireEvent::Open { context, name, .. } => {
            assert_eq!(context, None);
            assert_eq!(name.as_str(), "obs/logs");
        }
        other => panic!("expected OPEN, got {other:?}"),
    }
}

#[test]
fn test_reject_context_bad_length() {
    let good = TraceContext::start_at_edge(NODE_A, TraceId(16), SpanId(5), false).encode();
    assert_eq!(TraceContext::decode(&good[..21]), Err(ContextReject::BadLength));
    let mut long = good.to_vec();
    long.push(0);
    assert_eq!(TraceContext::decode(&long), Err(ContextReject::BadLength));
    assert_eq!(TraceContext::decode(&[]), Err(ContextReject::BadLength));

    // On the wire: a context TLV of 21 B, one running past the TLV area, and two contexts all reset
    // exactly that stream and consume exactly that frame.
    let mut truncated_entry = context_tlv(&good);
    truncated_entry.truncate(10);
    let mut twice = context_tlv(&good);
    twice.extend(context_tlv(&good));
    for tlv in [context_tlv(&good[..21]), truncated_entry, twice] {
        let frame = raw_frame(KIND_OPEN, 9, &tlv, b"rpc");
        let mut stream = frame.clone();
        stream.extend(raw_frame(KIND_DATA, 1, &[], b"next"));
        match wire::decode_frame(&stream).expect("framing intact") {
            Decoded::ResetStream { stream_id, reject, consumed, .. } => {
                assert_eq!(stream_id, sid(9));
                assert_eq!(reject.label(), REJECT_BAD_CONTEXT);
                assert_eq!(consumed, frame.len());
            }
            other => panic!("expected a stream reset, got {other:?}"),
        }
    }

    // The endpoint answers with an RST for the refused OPEN and keeps no stream.
    let mut ep = MuxHostEndpoint::new_authenticated();
    ep.reset_rejected(sid(9), pri(0));
    assert_eq!(
        ep.drain_outbound(),
        vec![MuxWireEvent::Rst { stream_id: sid(9), priority: pri(0) }]
    );
    assert_eq!(ep.stream_state(sid(9)), None);
}

#[test]
fn test_reject_context_on_non_open_frame() {
    let ctx = TraceContext::start_at_edge(NODE_A, TraceId(24), SpanId(7), true).encode();
    for (kind, body) in [(KIND_DATA, &b"payload"[..]), (2, &[][..]), (5, &[][..]), (6, &[][..])] {
        let frame = raw_frame(kind, 4, &context_tlv(&ctx), body);
        match wire::decode_frame(&frame).expect("framing intact") {
            Decoded::ResetStream { stream_id, reject, consumed, .. } => {
                assert_eq!(stream_id, sid(4));
                assert_eq!(reject.label(), REJECT_CONTEXT_ON_NON_OPEN);
                assert_eq!(consumed, frame.len());
            }
            other => panic!("kind {kind}: expected a stream reset, got {other:?}"),
        }
    }
    // A known stream goes to Reset when its frame is refused.
    let mut ep = MuxHostEndpoint::new_authenticated();
    ep.open_stream(sid(4), pri(1), StreamName::new("rpc").expect("name"), WindowCredit::new(64))
        .expect("open");
    let _ = ep.drain_outbound();
    ep.reset_rejected(sid(4), pri(1));
    assert_eq!(ep.stream_state(sid(4)), Some(StreamState::Reset));
    // Framing errors are not stream-local: the session must close.
    assert!(wire::decode_frame(&raw_frame(9, 4, &[], &[])).is_err(), "unknown kind");
    assert!(wire::decode_frame(&raw_frame(KIND_DATA, 0, &[], &[])).is_err(), "stream 0");
    assert_eq!(
        wire::decode_frame(&raw_frame(KIND_DATA, 4, &[], b"x")[..FRAME_HEADER_LEN]),
        Ok(Decoded::Incomplete)
    );
}

#[test]
fn sampling_is_exactly_trace_mod_8_or_forced_and_downstream_follows() {
    let mut sampled = 0;
    for t in 0..10_000u64 {
        let ctx = TraceContext::start_at_edge(NODE_A, TraceId(t), SpanId(1), false);
        assert_eq!(ctx.is_sampled(), t % 8 == 0, "trace {t}");
        assert_eq!(edge_samples(TraceId(t), false), t % 8 == 0);
        sampled += usize::from(ctx.is_sampled());
        let forced = TraceContext::start_at_edge(NODE_A, TraceId(t), SpanId(1), true);
        assert!(forced.is_sampled() && forced.is_forced(), "forced always samples");
        // Downstream follows the parent's decision, never re-decides.
        let child = ctx.child(SpanId(2)).child(SpanId(3));
        assert_eq!(child.is_sampled(), ctx.is_sampled());
        let decoded = TraceContext::decode(&child.encode()).expect("decode").expect("v1");
        assert_eq!(decoded.is_sampled(), ctx.is_sampled(), "an unsampled parent gives no span");
    }
    assert_eq!(sampled, 1_250);
}

#[test]
fn open_carries_the_context_and_the_child_keeps_root_and_trace() {
    let ctx = TraceContext::start_at_edge(NODE_A, TraceId(0x40), SpanId(0x51), false);
    let mut client = MuxHostEndpoint::new_authenticated();
    let mut server = MuxHostEndpoint::new_authenticated();
    client
        .open_stream_with_context(
            sid(1),
            pri(0),
            StreamName::new("samgr.resolve").expect("name"),
            WindowCredit::new(1024),
            Some(ctx),
        )
        .expect("open");
    let mut bytes = Vec::new();
    for ev in client.drain_outbound() {
        wire::encode_frame(&ev, &mut bytes).expect("encode");
    }
    assert_eq!(bytes.len(), FRAME_HEADER_LEN + 2 + CONTEXT_LEN + "samgr.resolve".len());
    let _ = server.ingest(decode_whole(&bytes)).expect("ingest");
    let accepted = server.accept_stream().expect("accepted");
    assert_eq!(accepted.context, Some(ctx));

    // A mock IPC hop on the serving node: the server's span becomes the next parent.
    let hop = accepted.context.expect("ctx").child(SpanId(0x99));
    assert_eq!(
        (hop.root_node, hop.trace, hop.parent_span),
        (root_node_of(NODE_A), TraceId(0x40), SpanId(0x99))
    );
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// The span the serving node would record for an accepted stream: `(root, trace, parent)`, only if the
/// context is sampled.
fn served_span(ctx: Option<TraceContext>) -> Option<(u32, TraceId, SpanId)> {
    ctx.filter(TraceContext::is_sampled).map(|c| (c.root_node, c.trace, c.parent_span))
}

/// Two bus sessions (QUIC-v2 transport + mux) over a link that drops 10 % of the datagrams.
fn call_over_lossy_link(ctx: TraceContext, seed: u64) -> Option<(u32, TraceId, SpanId)> {
    let a = StaticKeypair::from_secret([0x11; 32]);
    let b = StaticKeypair::from_secret([0x22; 32]);
    let ia = Identity { local: a, remote_static: b.public, eph_seed: [0x33; 32] };
    let ib = Identity { local: b, remote_static: a.public, eph_seed: [0x44; 32] };
    let mut s = [Session::connect(ConnectionId(7), &ia), Session::accept(ConnectionId(7), &ib)];
    let mut rng = Rng(seed);
    let mut link: Vec<(u64, usize, Vec<u8>)> = Vec::new();

    let mut client = MuxHostEndpoint::new_authenticated();
    let name = StreamName::new("bus/diag").expect("name");
    client
        .open_stream_with_context(sid(1), pri(0), name, WindowCredit::new(4096), Some(ctx))
        .expect("open");
    let _ = client.send_data(sid(1), pri(0), &[0xab; 600]).expect("data");
    let _ = client.close_stream(sid(1), pri(0)).expect("fin");
    let mut tx = Vec::new();
    for ev in client.drain_outbound() {
        wire::encode_frame(&ev, &mut tx).expect("encode");
    }
    let mut written = 0;
    let mut server = MuxHostEndpoint::new_authenticated();
    let mut rx: Vec<u8> = Vec::new();
    let mut accepted = None;
    let mut now = 0u64;
    for _ in 0..100_000 {
        link.sort_by_key(|p| p.0);
        while link.first().is_some_and(|p| p.0 <= now) {
            let (_, to, bytes) = link.remove(0);
            let _ = s[to].on_datagram(now, &bytes);
        }
        for e in &mut s {
            if e.next_deadline().is_some_and(|d| d <= now) {
                e.on_deadline(now);
            }
        }
        written += s[0].write(&tx[written..]);
        let mut buf = [0u8; 2048];
        loop {
            let n = s[1].read(&mut buf);
            if n == 0 {
                break;
            }
            rx.extend_from_slice(&buf[..n]);
        }
        while let Ok(Decoded::Frame { event, consumed }) = wire::decode_frame(&rx) {
            rx.drain(..consumed);
            let _ = server.ingest(event).expect("ingest");
        }
        if let Some(acc) = server.accept_stream() {
            accepted = Some(acc);
        }
        if accepted.is_some() && server.stream_state(sid(1)) == Some(StreamState::HalfClosedRemote)
        {
            assert_eq!(server.readable(sid(1)), 600);
            return served_span(accepted.and_then(|a| a.context));
        }
        for (from, e) in s.iter_mut().enumerate() {
            let mut d = [0u8; MAX_DATAGRAM];
            while let Some(n) = e.poll_transmit(now, &mut d) {
                if rng.next() % 100 >= 10 {
                    link.push((now + 5 * MS, 1 - from, d[..n].to_vec()));
                }
            }
        }
        let next = [link.iter().map(|p| p.0).min(), s[0].next_deadline(), s[1].next_deadline()]
            .into_iter()
            .flatten()
            .min()
            .expect("an event remains");
        now = now.max(next);
    }
    panic!("the call did not complete");
}

#[test]
fn context_crosses_two_bus_sessions_over_a_lossy_link() {
    for seed in [1u64, 7, 99] {
        let sampled = TraceContext::start_at_edge(NODE_A, TraceId(0x80), SpanId(0x0a), false);
        assert_eq!(
            call_over_lossy_link(sampled, seed),
            Some((root_node_of(NODE_A), TraceId(0x80), SpanId(0x0a))),
            "the receiver's span has (root, trace, parent)"
        );
        let unsampled = TraceContext::start_at_edge(NODE_A, TraceId(0x81), SpanId(0x0b), false);
        assert_eq!(
            call_over_lossy_link(unsampled, seed),
            None,
            "an unsampled parent gives no span"
        );
    }
}
