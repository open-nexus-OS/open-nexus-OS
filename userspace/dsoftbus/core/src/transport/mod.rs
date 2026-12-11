// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: QUIC-v2 transport core of the device bus (RFC-0128 §3–§4), sans-IO: a `Session` is fed
//! datagrams and deadlines and drained of datagrams; it reads no clock and owns no timer. One
//! ordered byte stream per session, Noise XK handshake, explicit-nonce packet protection, RFC 9002
//! loss detection + NewReno + pacing. Every bound below is const-asserted and degrades above it.
//! OWNERS: @runtime
//! STATUS: Functional (host-proven; the OS loop wiring is CW5)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/quic_v2_recovery.rs, userspace/dsoftbus/core/tests/quic_v2_rejects.rs, unit tests in the submodules
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

pub mod ack;
pub mod cc;
pub mod crypto;
pub mod handshake;
pub mod pacing;
pub mod packet;
pub mod recovery;
pub mod session;
pub mod stream;

pub use handshake::{Identity, Role};
pub use packet::{AckFrame, Frame, FrameReader, Header, PacketType};
pub use session::{CloseReason, ConnectionId, Session, SessionState, Stats};

/// One millisecond in the core's time unit (nanoseconds, always passed in by the caller).
pub const MS: u64 = 1_000_000;

/// Every datagram, in either direction, is at most this long (the ledger's PMTU rule).
pub const MAX_DATAGRAM: usize = 1200;
/// `{'Q','D', version, type, dcid:u32, pn:u32}` — also the AEAD's associated data.
pub const HEADER_LEN: usize = 12;
/// AEAD tag appended by `PacketCipher::seal`.
pub const TAG_LEN: usize = nexus_noise_xk::TAGLEN;
/// Largest frame payload of one PROTECTED packet.
pub const MAX_PLAINTEXT: usize = MAX_DATAGRAM - HEADER_LEN - TAG_LEN;

/// Unacknowledged stream bytes held per session; above it `write` accepts less (backpressure).
pub const SEND_BUFFER: usize = 64 * 1024;
/// Received bytes held per session (in order but unread, plus out-of-order segments).
pub const RECV_WINDOW: usize = 64 * 1024;
/// Upper clamp of the congestion window.
pub const MAX_CWND: u64 = 64 * 1024;
/// RFC 9002 §7.2: min(10·MDS, max(2·MDS, 14720)).
pub const INITIAL_WINDOW: u64 = 12_000;
/// RFC 9002 §7.2: 2·MDS.
pub const MIN_WINDOW: u64 = 2_400;
/// Disjoint out-of-order segments held above the in-order point; above it the packet is
/// dropped unacknowledged (the peer retransmits) and counted.
pub const REORDER_SEGMENTS: usize = 32;
/// Additional `(gap,len)` ranges of one ACK frame (the first range is extra, as in QUIC's
/// "ACK Range Count"); the generator forgets the oldest, the parser refuses more.
pub const MAX_ACK_RANGES: usize = 8;
/// Packet numbers behind the largest accepted one that may still be accepted once.
pub const REPLAY_WINDOW: u32 = 64;
/// Ack-eliciting packets tracked for loss detection; when full, no new one is sent.
pub const MAX_TRACKED: usize = 128;
/// Retransmission ranges queued: every lost tracked packet yields one, plus PTO probe clones.
pub const RETX_QUEUE: usize = MAX_TRACKED + 2;
/// Stream offsets are `u32` on the wire: a session carries at most 4 GiB, then closes.
pub const STREAM_LIMIT: u64 = 1 << 32;
/// The last packet number of the session's own space; the session closes before it would exceed it.
pub const PN_LAST: u32 = u32::MAX;

/// RFC 9002 §6.1.1.
pub const K_PACKET_THRESHOLD: u32 = 3;
/// RFC 9002 §6.1.2: kTimeThreshold = 9/8.
pub const K_TIME_THRESHOLD_NUM: u64 = 9;
pub const K_TIME_THRESHOLD_DEN: u64 = 8;
/// RFC 9002 §6.1.2.
pub const K_GRANULARITY_NS: u64 = MS;
/// RFC 9002 §6.2.2.
pub const K_INITIAL_RTT_NS: u64 = 333 * MS;
/// RFC 9002 §7.6.1: persistent congestion = 3 · PTO.
pub const K_PERSISTENT_CONGESTION_THRESHOLD: u64 = 3;
/// RFC 9000 §18.2 default max_ack_delay; also the delayed-ACK bound.
pub const MAX_ACK_DELAY_NS: u64 = 25 * MS;
/// RFC-0128 §4: give up a handshake 10 s after the first MSG1.
pub const HANDSHAKE_GIVE_UP_NS: u64 = 10_000 * MS;
/// RFC-0128 §4: idle timeout (effective: max(this, 3·PTO)); no keepalive.
pub const IDLE_TIMEOUT_NS: u64 = 30_000 * MS;
/// RFC 9002 §7.7: pacing rate = N · cwnd / srtt with N = 5/4.
pub const PACING_GAIN_NUM: u64 = 5;
pub const PACING_GAIN_DEN: u64 = 4;
/// RFC 9002 §7.7: the pacer's burst is at most the initial window.
pub const PACING_BURST: u64 = INITIAL_WINDOW;

const MDS: u64 = MAX_DATAGRAM as u64;
const INITIAL_PTO_NS: u64 = K_INITIAL_RTT_NS + 4 * (K_INITIAL_RTT_NS / 2);

const _: () = assert!(MAX_DATAGRAM <= 1200);
const _: () = assert!(HEADER_LEN == 12);
const _: () = assert!(INITIAL_WINDOW == min_u64(10 * MDS, max_u64(2 * MDS, 14_720)));
const _: () = assert!(MIN_WINDOW == 2 * MDS);
const _: () = assert!(MAX_CWND <= SEND_BUFFER as u64 && MAX_CWND >= INITIAL_WINDOW);
const _: () = assert!(SEND_BUFFER == 64 * 1024 && SEND_BUFFER.is_power_of_two());
const _: () = assert!(RECV_WINDOW == 64 * 1024 && RECV_WINDOW.is_power_of_two());
const _: () = assert!(REORDER_SEGMENTS == 32);
const _: () = assert!(MAX_ACK_RANGES == 8 && MAX_ACK_RANGES <= u8::MAX as usize);
// The window is one u64 bitmap: 64 packet numbers.
const _: () = assert!(REPLAY_WINDOW == u64::BITS);
const _: () = assert!(MAX_TRACKED as u64 * MDS >= MAX_CWND);
const _: () = assert!(RETX_QUEUE > MAX_TRACKED);
const _: () = assert!(packet::ACK_FRAME_MAX + packet::DATA_FRAME_OVERHEAD < MAX_PLAINTEXT);
const _: () = assert!(packet::MAX_DATA_PAYLOAD <= u16::MAX as usize);
const _: () = assert!(PACING_BURST == INITIAL_WINDOW && PACING_BURST >= MDS);
const _: () = assert!(HANDSHAKE_GIVE_UP_NS >= 3 * INITIAL_PTO_NS);
const _: () = assert!(IDLE_TIMEOUT_NS > HANDSHAKE_GIVE_UP_NS);
const _: () = assert!(MAX_ACK_DELAY_NS / 1_000 <= u16::MAX as u64);
const _: () = assert!(nexus_noise_xk::MSG2_LEN + HEADER_LEN <= MAX_DATAGRAM);

const fn min_u64(a: u64, b: u64) -> u64 {
    if a < b {
        a
    } else {
        b
    }
}

const fn max_u64(a: u64, b: u64) -> u64 {
    if a > b {
        a
    } else {
        b
    }
}

/// Why a datagram (or an encode request) was refused. Nothing of a refused datagram reaches
/// stream state; refusals of unauthenticated input never change session state.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// Datagram longer than `MAX_DATAGRAM`.
    Oversize,
    /// Shorter than its header, or a frame runs past the packet's end.
    Truncated,
    /// The first two bytes are not `QD`.
    BadMagic,
    /// A version-1 header (refused by RFC-0128 §3).
    Version1,
    /// Any version other than 1 or 2.
    BadVersion,
    /// Unknown packet type.
    BadType,
    /// The header's connection id is not this session's.
    WrongConnection,
    /// A handshake message this role or phase does not take (duplicate, wrong role, wrong length).
    UnexpectedHandshake,
    /// The Noise handshake failed; the session is closed.
    HandshakeFailed,
    /// A PROTECTED packet before the session holds a receive key.
    Unauthenticated,
    /// The packet number was accepted before.
    Replay,
    /// The packet number lies behind the replay window.
    StalePacketNumber,
    /// The AEAD did not open (tampered header, payload, or wrong key).
    Aead,
    /// A frame is malformed (unknown type, range underflow, offset overflow).
    MalformedFrame,
    /// An ACK names a packet number this endpoint never sent.
    AckOfUnsent,
    /// An ACK frame carries more than `MAX_ACK_RANGES` additional ranges.
    AckRangeOverflow,
    /// DATA beyond the receive window: dropped unacknowledged.
    DataBeyondWindow,
    /// A 33rd out-of-order segment: dropped unacknowledged, counted.
    ReorderFull,
    /// An encoder was asked for more than fits one datagram.
    PayloadTooLarge,
    /// The session is closed.
    Closed,
}
