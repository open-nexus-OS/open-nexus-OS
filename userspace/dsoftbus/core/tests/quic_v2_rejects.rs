// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Reject suite of the QUIC-v2 transport core (TASK-0024 P1, RFC-0128 §3 + Invariants).
//! A test peer runs the Noise XK initiator by hand against a responder `Session`, so it holds the
//! direction keys and can seal any packet (replays, stale pns, malformed frames, bogus ACKs).
//! Every reject is typed; nothing of a refused datagram reaches the stream.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: this file
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use dsoftbus_core::transport::packet::{
    encode_ack, encode_data, encode_handshake, encode_ping, PnRange, FRAME_ACK, FRAME_DATA,
    MAX_DATA_PAYLOAD,
};
use dsoftbus_core::transport::session::close_code;
use dsoftbus_core::transport::{
    AckFrame, CloseReason, ConnectionId, Frame, FrameReader, Header, Identity, PacketType, Reject,
    Session, SessionState, HEADER_LEN, MAX_ACK_RANGES, MAX_DATAGRAM, RECV_WINDOW, REORDER_SEGMENTS,
};
use nexus_noise_xk::{PacketCipher, StaticKeypair, XkInitiator, MSG1_LEN, MSG3_LEN};

const CID: ConnectionId = ConnectionId(7);

fn identities() -> (Identity, Identity) {
    let a = StaticKeypair::from_secret([0x11; 32]);
    let b = StaticKeypair::from_secret([0x22; 32]);
    (
        Identity { local: a, remote_static: b.public, eph_seed: [0x33; 32] },
        Identity { local: b, remote_static: a.public, eph_seed: [0x44; 32] },
    )
}

/// The test's hand-driven initiator, holding the session's direction keys.
struct Peer {
    send: PacketCipher,
    recv: PacketCipher,
}

impl Peer {
    fn seal(&self, pn: u32, plaintext: &[u8]) -> Vec<u8> {
        let hdr = Header { kind: PacketType::Protected, dcid: CID, pn }.encode();
        let mut out = vec![0u8; MAX_DATAGRAM + 64];
        out[..HEADER_LEN].copy_from_slice(&hdr);
        let n = self.send.seal(u64::from(pn), &hdr, plaintext, &mut out[HEADER_LEN..]).unwrap();
        out.truncate(HEADER_LEN + n);
        out
    }

    fn open(&self, datagram: &[u8]) -> Vec<u8> {
        let (hdr, raw, body) = Header::parse(datagram).unwrap();
        let mut out = vec![0u8; MAX_DATAGRAM];
        let n = self.recv.open(u64::from(hdr.pn), &raw, body, &mut out).unwrap();
        out.truncate(n);
        out
    }

    /// The ACK ranges of every datagram the session has to send now.
    fn drain_acks(&self, s: &mut Session, now: u64) -> Vec<Vec<PnRange>> {
        let mut acks = Vec::new();
        let mut buf = [0u8; MAX_DATAGRAM];
        while let Some(n) = s.poll_transmit(now, &mut buf) {
            for f in FrameReader::new(&self.open(&buf[..n])) {
                if let Ok(Frame::Ack(a)) = f {
                    acks.push(a.ranges().to_vec());
                }
            }
        }
        acks
    }
}

fn data(off: u32, bytes: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; bytes.len() + 16];
    let n = encode_data(off, bytes, &mut f).unwrap();
    f.truncate(n);
    f
}

fn ping() -> Vec<u8> {
    let mut f = [0u8; 1];
    encode_ping(&mut f).unwrap();
    f.to_vec()
}

fn handshake_datagram(kind: PacketType, payload: &[u8]) -> Vec<u8> {
    let mut d = [0u8; MAX_DATAGRAM];
    let n = encode_handshake(&Header { kind, dcid: CID, pn: 0 }, payload, &mut d).unwrap();
    d[..n].to_vec()
}

/// A responder session established with the test peer; its confirming PING is drained.
fn established() -> (Session, Peer) {
    let (ia, ib) = identities();
    let mut s = Session::accept(CID, &ib);
    let mut xk = XkInitiator::new(ia.local, ia.remote_static, ia.eph_seed);
    let mut m1 = [0u8; MSG1_LEN];
    xk.write_msg1(&mut m1);
    s.on_datagram(0, &handshake_datagram(PacketType::Msg1, &m1)).unwrap();
    let mut out = [0u8; MAX_DATAGRAM];
    let n = s.poll_transmit(0, &mut out).unwrap();
    let (h, _, body) = Header::parse(&out[..n]).unwrap();
    assert_eq!(h.kind, PacketType::Msg2);
    let mut m3 = [0u8; MSG3_LEN];
    let keys = xk.read_msg2_write_msg3(body, &mut m3).unwrap();
    s.on_datagram(1, &handshake_datagram(PacketType::Msg3, &m3)).unwrap();
    assert_eq!(s.state(), SessionState::Established);
    let (send, recv) = PacketCipher::pair(keys);
    let peer = Peer { send, recv };
    let n = s.poll_transmit(1, &mut out).unwrap();
    assert_eq!(peer.open(&out[..n]), ping(), "the responder confirms with a PING");
    (s, peer)
}

fn read_all(s: &mut Session) -> Vec<u8> {
    let mut out = vec![0u8; RECV_WINDOW];
    let n = s.read(&mut out);
    out.truncate(n);
    out
}

fn closes_with_violation(s: &mut Session, peer: &Peer) {
    assert_eq!(s.state(), SessionState::Closed(CloseReason::ProtocolViolation));
    let mut out = [0u8; MAX_DATAGRAM];
    let n = s.poll_transmit(10, &mut out).expect("CLOSE leaves once");
    assert_eq!(
        FrameReader::new(&peer.open(&out[..n])).next(),
        Some(Ok(Frame::Close { code: close_code::PROTOCOL_VIOLATION }))
    );
    assert!(s.poll_transmit(11, &mut out).is_none());
    assert!(s.next_deadline().is_none());
}

#[test]
fn test_reject_replay_or_stale_packet_number() {
    let (mut s, peer) = established();
    let d = peer.seal(100, &data(0, b"abc"));
    assert_eq!(s.on_datagram(2, &d), Ok(()));
    assert_eq!(read_all(&mut s), b"abc");
    // The same packet again: refused before open, nothing re-enters the stream.
    assert_eq!(s.on_datagram(3, &d), Err(Reject::Replay));
    assert_eq!(s.readable(), 0);
    // 64 behind the largest: outside the window.
    assert_eq!(s.on_datagram(4, &peer.seal(36, &ping())), Err(Reject::StalePacketNumber));
    // 63 behind and unseen: accepted once.
    let d37 = peer.seal(37, &data(3, b"def"));
    assert_eq!(s.on_datagram(5, &d37), Ok(()));
    assert_eq!(s.on_datagram(6, &d37), Err(Reject::Replay));
    assert_eq!(read_all(&mut s), b"def");
    assert_eq!(s.state(), SessionState::Established);
    assert_eq!(s.stats().rejected, 3);
}

#[test]
fn test_reject_unauthenticated_data_before_handshake() {
    let (ia, ib) = identities();
    let (_, peer) = established();
    let forged = peer.seal(0, &data(0, b"early"));
    // Responder before MSG1, and initiator before MSG2: no receive key exists.
    let mut r = Session::accept(CID, &ib);
    assert_eq!(r.on_datagram(0, &forged), Err(Reject::Unauthenticated));
    let mut i = Session::connect(CID, &ia);
    assert_eq!(i.on_datagram(0, &forged), Err(Reject::Unauthenticated));
    for s in [&mut r, &mut i] {
        assert_eq!(s.readable(), 0);
        assert_eq!(s.state(), SessionState::Handshaking);
    }
    // A CLOSE without a key closes nothing.
    let mut close = [0u8; 2];
    let n = dsoftbus_core::transport::packet::encode_close(0, &mut close).unwrap();
    assert_eq!(r.on_datagram(1, &peer.seal(1, &close[..n])), Err(Reject::Unauthenticated));
    assert_eq!(r.state(), SessionState::Handshaking);
    // Established, but sealed under another session's key: the AEAD refuses it.
    let (mut s, _) = established();
    let (send, recv) =
        PacketCipher::pair(nexus_noise_xk::TransportKeys { send: [9; 32], recv: [8; 32] });
    let stranger = Peer { send, recv };
    assert_eq!(s.on_datagram(2, &stranger.seal(5, &data(0, b"x"))), Err(Reject::Aead));
    assert_eq!(s.readable(), 0);
    assert_eq!(s.state(), SessionState::Established);
}

#[test]
fn test_reject_oversize_datagram_or_reassembly_overflow() {
    let (mut s, peer) = established();
    let mut d = peer.seal(1, &ping());
    d.resize(MAX_DATAGRAM + 1, 0);
    assert_eq!(s.on_datagram(2, &d), Err(Reject::Oversize));
    assert_eq!(Header::parse(&d).err(), Some(Reject::Oversize));
    // 32 disjoint out-of-order segments fit; the 33rd is dropped and stays unacknowledged.
    let mut pn = 10;
    for k in 1..=REORDER_SEGMENTS as u32 {
        assert_eq!(s.on_datagram(3, &peer.seal(pn, &data(200 * k, &[k as u8; 100]))), Ok(()));
        pn += 1;
    }
    let overflow_pn = pn;
    let extra = peer.seal(overflow_pn, &data(200 * 33, &[33; 100]));
    assert_eq!(s.on_datagram(4, &extra), Err(Reject::ReorderFull));
    assert_eq!(s.stats().reorder_dropped, 1);
    let acks = peer.drain_acks(&mut s, 4);
    assert!(!acks.is_empty());
    for ranges in &acks {
        assert!(!ranges.iter().any(|r| r.lo <= overflow_pn && overflow_pn <= r.hi));
    }
    // Filling the hole in front of the first segment delivers it in order.
    assert_eq!(s.on_datagram(5, &peer.seal(pn + 1, &data(0, &[0; 200]))), Ok(()));
    let got = read_all(&mut s);
    assert_eq!(got.len(), 300);
    assert_eq!(&got[200..], &[1u8; 100]);
}

#[test]
fn test_reject_quic_frame_bad_magic() {
    let (mut s, peer) = established();
    let mut d = peer.seal(1, &ping());
    d[0] = b'X';
    assert_eq!(Header::parse(&d).err(), Some(Reject::BadMagic));
    assert_eq!(s.on_datagram(2, &d), Err(Reject::BadMagic));
    let mut d = peer.seal(1, &ping());
    d[3] = 9;
    assert_eq!(s.on_datagram(2, &d), Err(Reject::BadType));
    d[3] = PacketType::Protected as u8;
    d[4] ^= 1;
    assert_eq!(s.on_datagram(2, &d), Err(Reject::WrongConnection));
    assert_eq!(s.state(), SessionState::Established);
}

#[test]
fn test_reject_quic_frame_truncated_payload() {
    assert_eq!(
        Header::parse(&[b'Q', b'D', 2, 4, 0, 0, 0, 7, 0, 0, 0]).err(),
        Some(Reject::Truncated)
    );
    assert_eq!(Header::parse(&[]).err(), Some(Reject::Truncated));
    // DATA declares 10 bytes but carries 3; ACK stops inside its fixed part.
    let short_data = [FRAME_DATA, 0, 0, 0, 0, 0, 10, 1, 2, 3];
    assert_eq!(FrameReader::new(&short_data).next(), Some(Err(Reject::Truncated)));
    let short_ack = [FRAME_ACK, 0, 0, 0, 1, 0];
    assert_eq!(FrameReader::new(&short_ack).next(), Some(Err(Reject::Truncated)));
    // A handshake message of the wrong length changes nothing.
    let (_, ib) = identities();
    let mut r = Session::accept(CID, &ib);
    let short_msg1 = handshake_datagram(PacketType::Msg1, &[0u8; MSG1_LEN - 1]);
    assert_eq!(r.on_datagram(0, &short_msg1), Err(Reject::UnexpectedHandshake));
    assert_eq!(r.state(), SessionState::Handshaking);
    // Authenticated but truncated: a protocol violation, the session closes.
    let (mut s, peer) = established();
    assert_eq!(s.on_datagram(2, &peer.seal(1, &short_data)), Err(Reject::Truncated));
    assert_eq!(s.readable(), 0);
    closes_with_violation(&mut s, &peer);
}

#[test]
fn test_reject_quic_frame_oversized_payload_encode() {
    let mut buf = [0u8; 2 * MAX_DATAGRAM];
    let big = vec![1u8; MAX_DATA_PAYLOAD + 1];
    assert_eq!(encode_data(0, &big, &mut buf), Err(Reject::PayloadTooLarge));
    assert_eq!(encode_data(0, &[], &mut buf), Err(Reject::PayloadTooLarge));
    assert_eq!(encode_data(u32::MAX, &[1, 2], &mut buf), Err(Reject::PayloadTooLarge));
    let mut d = [0u8; MAX_DATAGRAM];
    let hdr = Header { kind: PacketType::Msg2, dcid: CID, pn: 0 };
    let too_long = vec![0u8; MAX_DATAGRAM - HEADER_LEN + 1];
    assert_eq!(encode_handshake(&hdr, &too_long, &mut d), Err(Reject::PayloadTooLarge));
    // The largest DATA frame makes a datagram of exactly 1200 B, and it is accepted.
    let (mut s, peer) = established();
    let full = vec![5u8; MAX_DATA_PAYLOAD];
    let dg = peer.seal(1, &data(0, &full));
    assert_eq!(dg.len(), MAX_DATAGRAM);
    assert_eq!(s.on_datagram(2, &dg), Ok(()));
    assert_eq!(read_all(&mut s), full);
    // Oversized on the wire: a declared length above the bound is malformed.
    let mut f = vec![FRAME_DATA, 0, 0, 0, 0];
    f.extend_from_slice(&((MAX_DATA_PAYLOAD + 1) as u16).to_be_bytes());
    assert_eq!(FrameReader::new(&f).next(), Some(Err(Reject::MalformedFrame)));
}

#[test]
fn test_reject_quic_frame_v1() {
    let (mut s, peer) = established();
    let mut d = peer.seal(1, &ping());
    d[2] = 1;
    assert_eq!(Header::parse(&d).err(), Some(Reject::Version1));
    assert_eq!(s.on_datagram(2, &d), Err(Reject::Version1));
    d[2] = 3;
    assert_eq!(s.on_datagram(2, &d), Err(Reject::BadVersion));
    // The genuine packet (version 2) still opens: the refusals moved no state.
    assert_eq!(s.on_datagram(3, &peer.seal(1, &ping())), Ok(()));
}

#[test]
fn test_reject_ack_of_unsent_packet_number() {
    let (mut s, peer) = established();
    // The session has sent exactly pn 0 (its confirming PING).
    let ok = AckFrame::from_intervals(0, &[PnRange { lo: 0, hi: 0 }]).unwrap();
    let mut f = [0u8; 64];
    let n = encode_ack(&ok, &mut f).unwrap();
    assert_eq!(s.on_datagram(2, &peer.seal(1, &f[..n])), Ok(()));
    let bogus = AckFrame::from_intervals(0, &[PnRange { lo: 0, hi: 5 }]).unwrap();
    let n = encode_ack(&bogus, &mut f).unwrap();
    assert_eq!(s.on_datagram(3, &peer.seal(2, &f[..n])), Err(Reject::AckOfUnsent));
    closes_with_violation(&mut s, &peer);
}

#[test]
fn test_reject_ack_range_overflow() {
    // Parser: 9 additional ranges are one too many.
    let mut f = vec![FRAME_ACK, 0, 0, 0x10, 0, 0, 0, 0, 0, (MAX_ACK_RANGES + 1) as u8];
    f.extend(std::iter::repeat_n([0u8, 0, 0, 0], MAX_ACK_RANGES + 1).flatten());
    assert_eq!(FrameReader::new(&f).next(), Some(Err(Reject::AckRangeOverflow)));
    let (mut s, peer) = established();
    assert_eq!(s.on_datagram(2, &peer.seal(1, &f)), Err(Reject::AckRangeOverflow));
    closes_with_violation(&mut s, &peer);

    // Generator: 30 packets with gaps → at most 1 + 8 ranges, the oldest forgotten.
    let (mut s, peer) = established();
    let mut last = Vec::new();
    for k in 0..30u32 {
        assert_eq!(s.on_datagram(2, &peer.seal(2 * k + 1, &ping())), Ok(()));
        if let Some(a) = peer.drain_acks(&mut s, 2).pop() {
            last = a;
        }
    }
    assert_eq!(last.len(), MAX_ACK_RANGES + 1);
    assert_eq!(last[0], PnRange { lo: 59, hi: 59 });
    assert_eq!(last[MAX_ACK_RANGES], PnRange { lo: 43, hi: 43 });
}

#[test]
fn test_reject_data_offset_beyond_window() {
    let (mut s, peer) = established();
    let window = RECV_WINDOW as u32;
    let beyond = peer.seal(1, &data(window, &[1; 10]));
    assert_eq!(s.on_datagram(2, &beyond), Err(Reject::DataBeyondWindow));
    assert_eq!(s.stats().window_dropped, 1);
    // Far beyond (an attacker's offset) is the same drop, never a write.
    assert_eq!(
        s.on_datagram(2, &peer.seal(2, &data(1 << 30, &[1; 10]))),
        Err(Reject::DataBeyondWindow)
    );
    assert_eq!(s.readable(), 0);
    assert_eq!(s.state(), SessionState::Established);
    // Exactly at the window's end is accepted (held out of order).
    assert_eq!(s.on_datagram(3, &peer.seal(3, &data(window - 10, &[2; 10]))), Ok(()));
    s.on_deadline(1_000_000_000);
    let acks = peer.drain_acks(&mut s, 1_000_000_000);
    let acked = |pn: u32| acks.iter().flatten().any(|r| r.lo <= pn && pn <= r.hi);
    assert!(acked(3));
    assert!(!acked(1) && !acked(2), "dropped DATA must stay unacknowledged");
}

#[test]
fn test_reject_tampered_header_fails_aead() {
    let (mut s, peer) = established();
    let genuine = peer.seal(5, &data(0, b"payload"));
    // The pn is associated data and nonce: changing it fails the AEAD and burns nothing.
    let mut t = genuine.clone();
    t[HEADER_LEN - 1] ^= 1; // pn 5 → 4
    assert_eq!(s.on_datagram(2, &t), Err(Reject::Aead));
    // A flipped ciphertext or tag byte fails too.
    let mut t = genuine.clone();
    let last = t.len() - 1;
    t[last] ^= 0x80;
    assert_eq!(s.on_datagram(2, &t), Err(Reject::Aead));
    let mut t = genuine.clone();
    t[HEADER_LEN] ^= 0x01;
    assert_eq!(s.on_datagram(2, &t), Err(Reject::Aead));
    assert_eq!(s.readable(), 0);
    // The forgeries moved neither the window nor the stream: pn 4 and the genuine pn 5 open.
    assert_eq!(s.on_datagram(3, &peer.seal(4, &ping())), Ok(()));
    assert_eq!(s.on_datagram(3, &genuine), Ok(()));
    assert_eq!(read_all(&mut s), b"payload");
}

/// A handshake message that does not authenticate (an off-path sender who knows the cid) is
/// dropped like any unauthenticated packet: the session stays open and the real MSG3 that
/// follows still establishes it (the Noise step is transactional; the give-up bounds the wait).
#[test]
fn test_reject_forged_handshake_message_does_not_abort_the_session() {
    let (ia, ib) = identities();
    let mut s = Session::accept(CID, &ib);
    let mut xk = XkInitiator::new(ia.local, ia.remote_static, ia.eph_seed);
    let mut m1 = [0u8; MSG1_LEN];
    xk.write_msg1(&mut m1);
    s.on_datagram(0, &handshake_datagram(PacketType::Msg1, &m1)).unwrap();
    let mut out = [0u8; MAX_DATAGRAM];
    let n = s.poll_transmit(0, &mut out).unwrap();
    let (_, _, body) = Header::parse(&out[..n]).unwrap();
    let mut m3 = [0u8; MSG3_LEN];
    xk.read_msg2_write_msg3(body, &mut m3).unwrap();

    let mut forged = m3;
    forged[3] ^= 0x40;
    assert_eq!(s.on_datagram(1, &handshake_datagram(PacketType::Msg3, &forged)), Err(Reject::Aead));
    assert_ne!(s.state(), SessionState::Established);
    assert!(!matches!(s.state(), SessionState::Closed(_)), "a forged MSG3 must not close");

    s.on_datagram(2, &handshake_datagram(PacketType::Msg3, &m3)).unwrap();
    assert_eq!(s.state(), SessionState::Established);
}
