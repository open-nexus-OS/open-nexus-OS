// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: socket contract v2's shared objects (RFC-0105 §2) — the ONE layout the stack and
//! every client map: the session object (the event ring + two words), the TCP socket object
//! (`[4096 header][rx 2^r][tx 2^t]`, rx and tx ARE the stack library's socket buffers) and the
//! UDP socket object (`[4096 header][rx record ring][tx record ring]`). Pure offsets and the
//! event codec; who writes which word is stated per word (a side never reads back what it
//! published — RFC-0125's rule, kept by the side's private shadows, `window`).
//!
//! Header words sit on separate 64-byte lines per writer: the stack's words on lines 0–1, the
//! client's on line 2, so one side's stores never share a line with the other's.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (sizes, offsets disjoint, the event codec, rejects)

use crate::wire::{LOG2_MAX, LOG2_MIN, TCP_LOG2_DEFAULT};

/// Header bytes of every socket object (one page).
pub const OBJECT_HEADER: usize = 4096;
/// Sockets per session (RFC-0105 §2, const-asserted against the per-session table).
pub const MAX_SOCKETS: usize = 64;
/// Sessions per identity and in all.
pub const SESSIONS_PER_IDENTITY: usize = 4;
pub const SESSIONS_MAX: usize = 32;
/// Admitted UDP remotes a socket remembers (RFC-0105 §2): a miss is evaluated by policyd and
/// replaces the oldest; on a client socket the same ring is the receive filter.
pub const UDP_ADMIT_CACHE: usize = 8;
/// The first port the stack picks for a socket nobody named a port for (a TCP connect, a UDP
/// client socket): `EPHEMERAL_FIRST..=65535`, [`EPHEMERAL_PORTS`] ports.
pub const EPHEMERAL_FIRST: u16 = 49152;
/// Ports in the ephemeral range (16 384).
pub const EPHEMERAL_PORTS: u16 = u16::MAX - EPHEMERAL_FIRST + 1;

/// The socket handle an event about the session itself names (e.g. the session gave way).
pub const SESSION_SOCK: u32 = 0xFFFF_FFFF;

// ----- the session object ---------------------------------------------------------------

/// The session object: 8 KiB, mapped read-write by both sides.
pub const SESSION_BYTES: usize = 8192;
/// Its event ring starts at the object's base (RFC-0125 header first).
pub const EVENT_RING_BASE: usize = 0;
/// Bytes of one event (one ring slot).
pub const EVENT_BYTES: usize = 16;
/// Event ring slots (the stack produces).
pub const EVENT_SLOTS: u32 = 256;
/// `stack_need_kick` (stack-written u32): the stack stores 1 before it parks; a client that
/// changed a socket word does `swap(0) == 1` → sends `KICK`.
pub const SESSION_NEED_KICK: usize = 4352;
/// `overflow` (stack-written u32): events dropped on a full ring; a client that sees it move
/// rescans its sockets' headers (every event is an edge of a level kept there).
pub const SESSION_OVERFLOW: usize = SESSION_NEED_KICK + 64;

/// Event kinds.
pub mod event {
    /// RX empty → non-empty.
    pub const READABLE: u8 = 1;
    /// A new lease or more room (only while the client set `tx_want`).
    pub const WRITABLE: u8 = 2;
    pub const CONNECTED: u8 = 3;
    /// `sock` = the listener.
    pub const ACCEPTED: u8 = 4;
    /// `a`: 0 FIN, 1 reset.
    pub const CLOSED: u8 = 5;
    /// `a` = the status.
    pub const ERROR: u8 = 6;
    /// `a` = v4 address, `b` = prefix | up << 8 | interface index << 16, `flags` = the cause
    /// ([`super::addr_cause`]).
    pub const ADDR: u8 = 7;
    /// `a` = sequence, `b` = round trip in µs or [`super::PING_LOST`].
    pub const PING: u8 = 8;
    /// A `RESOLVE`'s answer: `flags` = 0 or the status, `a` = the tag, `b` = the v4 address
    /// (`u32::from_le_bytes` of its four bytes, as `ADDR`'s `a`).
    pub const RESOLVED: u8 = 9;
    /// A link edge the stack acted on (an up it resumed on, a down, the driver gone, the user's
    /// switch): `flags` = the interface state after it (`wire::if_state`), `a` = the link word,
    /// `b` = the interface index. Raised beside `ADDR` cause 5, never in its place; the level is
    /// `IF_INFO`'s (amendment 2026-12-17).
    pub const LINK: u8 = 10;
    /// The one kind a STATUS session hears (amendment 2026-12-28): `a` = the interface's
    /// status word ([`super::IfStatus`]), `b` = how often that word changed. Sent once per
    /// interface at `OPEN` and at every change; a full session never gets it.
    pub const STATUS: u8 = 11;
}

/// What a status session learns of one interface: that it is there, whether its link is up,
/// whether it holds an address, and its medium — no address, no hardware address, no name.
/// The word: `ifindex | present << 8 | link << 9 | addressed << 10 | medium << 16`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IfStatus {
    pub ifindex: u8,
    pub present: bool,
    pub link: bool,
    pub addressed: bool,
    /// `wire::medium`: 0 not said, 1 cable, 2 wlan.
    pub medium: u8,
}

impl IfStatus {
    const PRESENT: u32 = 1 << 8;
    const LINK: u32 = 1 << 9;
    const ADDRESSED: u32 = 1 << 10;
    /// Every bit the word may carry: the index, the three levels, the medium's two bits.
    const KNOWN: u32 = 0xFF | Self::PRESENT | Self::LINK | Self::ADDRESSED | 0x3 << 16;

    /// The `STATUS` event's `a`.
    pub const fn word(&self) -> u32 {
        self.ifindex as u32
            | (self.present as u32) << 8
            | (self.link as u32) << 9
            | (self.addressed as u32) << 10
            | (self.medium as u32 & 0x3) << 16
    }

    /// `None` for a word with a bit this contract does not name, or a medium it does not know.
    pub const fn from_word(a: u32) -> Option<Self> {
        let medium = (a >> 16) as u8;
        if a & !Self::KNOWN != 0 || medium > crate::wire::medium::WLAN {
            return None;
        }
        Some(Self {
            ifindex: a as u8,
            present: a & Self::PRESENT != 0,
            link: a & Self::LINK != 0,
            addressed: a & Self::ADDRESSED != 0,
            medium,
        })
    }
}

/// The interface index in an `ADDR` event's `b` (zero while the stack has one interface).
pub const fn addr_ifindex(b: u32) -> u8 {
    (b >> 16) as u8
}

/// Why an `ADDR` event was raised: its `flags` (RFC-0105 §2 "events and ops"). The event is an
/// edge of a level; a client that only reads `up` (bit 8 of `b`) stays correct.
pub mod addr_cause {
    /// The interface got an address it did not hold (`up` = 1).
    pub const BOUND: u8 = 1;
    /// Another address replaced the held one: every TCP socket on the old one got `ERROR`.
    pub const CHANGED: u8 = 2;
    /// Renewed or revalidated: times or verification changed, the address did not.
    pub const REFRESHED: u8 = 3;
    /// The address was removed (expiry or NAK; `up` = 0, `a` = the address that left).
    pub const LOST: u8 = 4;
    /// Held, but the link is down or the lease is being revalidated (`up` stays 1).
    pub const UNVERIFIED: u8 = 5;
}

/// A ping's `b` when no answer came within its give-up time.
pub const PING_LOST: u32 = 0xFFFF_FFFF;

/// One event: `{kind:u8, flags:u8, 0:u16, sock:u32, a:u32, b:u32}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u8,
    pub flags: u8,
    pub sock: u32,
    pub a: u32,
    pub b: u32,
}

impl Event {
    pub fn encode(&self) -> [u8; EVENT_BYTES] {
        let mut out = [0u8; EVENT_BYTES];
        out[0] = self.kind;
        out[1] = self.flags;
        out[4..8].copy_from_slice(&self.sock.to_le_bytes());
        out[8..12].copy_from_slice(&self.a.to_le_bytes());
        out[12..16].copy_from_slice(&self.b.to_le_bytes());
        out
    }

    /// `None` for an unknown kind or non-zero reserved bytes (the client counts and skips it).
    pub fn decode(b: &[u8; EVENT_BYTES]) -> Option<Self> {
        if !(event::READABLE..=event::STATUS).contains(&b[0]) || b[2..4] != [0, 0] {
            return None;
        }
        Some(Self {
            kind: b[0],
            flags: b[1],
            sock: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            a: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            b: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        })
    }
}

// ----- the TCP socket object ------------------------------------------------------------

/// Stack-written words (lines 0–1).
pub mod tcp {
    /// u32: 1 ESTABLISHED, 2 RX_EOF, 4 TX_SHUT, 8 RESET.
    pub const STATE: usize = 0;
    /// u32: a status code (`wire::status`), 0 = none.
    pub const ERROR: usize = 4;
    /// u64: the stream position up to which RX bytes are readable.
    pub const RX_HEAD: usize = 8;
    /// u32: 1 = less than half the RX buffer is free; the client kicks after it reads.
    pub const RX_WANT_KICK: usize = 16;
    /// u32: the lease's epoch; changes last when a new lease is issued.
    pub const TX_EPOCH: usize = 20;
    /// u32: the lease's first free byte (physical offset into TX storage).
    pub const TX_OFF: usize = 24;
    /// u32: the lease's free bytes (only grows within an epoch).
    pub const TX_LEN: usize = 28;
    /// 20 bytes: local address (`wire::WireAddr`).
    pub const LOCAL: usize = 32;
    /// 20 bytes: peer address.
    pub const PEER: usize = 52;
    /// Client-written words (line 2).
    /// u64: the stream position up to which the client has read.
    pub const RX_TAIL: usize = 128;
    /// u64: `epoch << 32 | n` — the client's one commit per lease.
    pub const TX_COMMIT: usize = 136;
    /// u32: 1 = the client wants a WRITABLE event.
    pub const TX_WANT: usize = 144;

    pub const ESTABLISHED: u32 = 1;
    pub const RX_EOF: u32 = 2;
    pub const TX_SHUT: u32 = 4;
    pub const RESET: u32 = 8;
}

/// Bytes of a TCP socket object with `2^rx_log2` RX and `2^tx_log2` TX bytes; `None` outside
/// the contract's range.
pub const fn tcp_object_bytes(rx_log2: u8, tx_log2: u8) -> Option<usize> {
    if rx_log2 < LOG2_MIN || rx_log2 > LOG2_MAX || tx_log2 < LOG2_MIN || tx_log2 > LOG2_MAX {
        return None;
    }
    Some(OBJECT_HEADER + (1usize << rx_log2) + (1usize << tx_log2))
}

/// Offset of the RX storage in a TCP socket object.
pub const fn tcp_rx_at() -> usize {
    OBJECT_HEADER
}

/// Offset of the TX storage in a TCP socket object.
pub const fn tcp_tx_at(rx_log2: u8) -> usize {
    OBJECT_HEADER + (1usize << rx_log2)
}

/// `TX_COMMIT`'s value.
pub const fn tx_commit(epoch: u32, n: u32) -> u64 {
    ((epoch as u64) << 32) | n as u64
}

/// `(epoch, n)` of a `TX_COMMIT` value.
pub const fn tx_commit_parts(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

// ----- the UDP socket object ------------------------------------------------------------

/// Stack-written words of the UDP header.
pub mod udp {
    /// u32: a status code, 0 = none.
    pub const ERROR: usize = 4;
    /// 20 bytes: the bound local address.
    pub const LOCAL: usize = 32;
    /// u32 (stack): records dropped (bad length/kind/reserved, or an unadmitted destination).
    pub const DROPPED: usize = 64;
}

/// Bytes of one UDP record ring slot (RFC-0125 `S = 8`).
pub const UDP_SLOT_BYTES: usize = 8;
/// A record's header: `{len:u16, kind:u8 (0 pad | 4 | 6), flags:u8, port:u16, 0:u16, addr[16]}`.
pub const UDP_RECORD_HEADER: usize = 24;
/// A record's payload limit (one datagram).
pub const UDP_PAYLOAD_MAX: usize = 1472;

/// Slots of a UDP record ring whose data area is `2^log2` bytes.
pub const fn udp_ring_slots(log2: u8) -> u32 {
    ((1usize << log2) / UDP_SLOT_BYTES) as u32
}

/// Bytes one record ring occupies (RFC-0125 header + its data area).
pub const fn udp_ring_bytes(log2: u8, header_bytes: usize) -> usize {
    header_bytes + (1usize << log2)
}

/// Offsets `(rx_ring, tx_ring, object_bytes)` of a UDP socket object whose rings' data areas are
/// `2^rx_log2` and `2^tx_log2` bytes; `header_bytes` is RFC-0125's ring header
/// (`nexus_driverkit::shared_ring::HEADER_BYTES`). `None` outside the contract's range.
pub const fn udp_object(
    rx_log2: u8,
    tx_log2: u8,
    header_bytes: usize,
) -> Option<(usize, usize, usize)> {
    if rx_log2 < LOG2_MIN || rx_log2 > LOG2_MAX || tx_log2 < LOG2_MIN || tx_log2 > LOG2_MAX {
        return None;
    }
    let rx = OBJECT_HEADER;
    let tx = rx + udp_ring_bytes(rx_log2, header_bytes);
    // Each ring starts on a 64-byte line (RFC-0125 attach requires `base % 64 == 0`).
    let tx = (tx + 63) & !63;
    Some((rx, tx, tx + udp_ring_bytes(tx_log2, header_bytes)))
}

/// Slots one record of `payload` bytes occupies (header + payload, padded to the slot size).
pub const fn udp_record_slots(payload: usize) -> u32 {
    ((UDP_RECORD_HEADER + payload).div_ceil(UDP_SLOT_BYTES)) as u32
}

const _: () = assert!(MAX_SOCKETS <= u16::MAX as usize);
/// What the stack holds for a session whose sockets all have the default sizes: 33 MiB.
const _: () = assert!(match tcp_object_bytes(TCP_LOG2_DEFAULT, TCP_LOG2_DEFAULT) {
    Some(bytes) => MAX_SOCKETS * bytes <= 64 << 20,
    None => false,
});
const _: () = assert!(UDP_ADMIT_CACHE == 8, "RFC-0105 §2: 8 admitted remotes per UDP socket");
const _: () = assert!(SESSION_OVERFLOW + 4 <= SESSION_BYTES);
const _: () = assert!(tcp::TX_WANT + 4 <= OBJECT_HEADER);
const _: () = assert!(tcp::PEER + 20 <= tcp::RX_TAIL, "stack lines end before the client's line");
const _: () = assert!(udp_record_slots(UDP_PAYLOAD_MAX) < udp_ring_slots(LOG2_MIN));

#[cfg(test)]
mod tests {
    use super::*;

    const RING_HEADER: usize = 192;

    #[test]
    fn the_session_ring_and_words_fit_the_object() {
        let ring_end = EVENT_RING_BASE + RING_HEADER + EVENT_SLOTS as usize * EVENT_BYTES;
        assert!(ring_end <= SESSION_NEED_KICK);
        assert_eq!(SESSION_NEED_KICK % 64, 0);
        assert_eq!(SESSION_OVERFLOW % 64, 0);
    }

    #[test]
    fn tcp_storage_follows_the_header_and_sizes_add_up() {
        assert_eq!(tcp_object_bytes(16, 16), Some(4096 + 65_536 * 2));
        assert_eq!(tcp_tx_at(14), 4096 + 16_384);
        assert_eq!(tcp_object_bytes(11, 16), None);
        assert_eq!(tcp_object_bytes(16, 21), None);
        assert_eq!(tx_commit_parts(tx_commit(7, 1234)), (7, 1234));
    }

    #[test]
    fn udp_rings_are_line_aligned_and_disjoint() {
        let (rx, tx, end) = udp_object(12, 13, RING_HEADER).expect("in range");
        assert_eq!(rx, 4096);
        assert_eq!(tx % 64, 0);
        assert!(tx >= rx + RING_HEADER + 4096);
        assert_eq!(end, tx + RING_HEADER + 8192);
        assert_eq!(udp_record_slots(0), 3);
        assert_eq!(udp_record_slots(1472), 187);
    }

    #[test]
    fn events_round_trip() {
        let e = Event {
            kind: event::ADDR,
            flags: 0,
            sock: SESSION_SOCK,
            a: 0x0f02_000a,
            b: 24 | 1 << 8,
        };
        assert_eq!(Event::decode(&e.encode()), Some(e));
        assert_eq!(addr_ifindex(e.b), 0);
        assert_eq!(addr_ifindex(24 | 1 << 8 | 1 << 16), 1);
        // A link edge: the state after it, the link word, the interface.
        let link = Event { kind: event::LINK, flags: 1, sock: SESSION_SOCK, a: 0, b: 0 };
        assert_eq!(Event::decode(&link.encode()), Some(link));
    }

    #[test]
    fn a_status_word_round_trips_and_is_its_five_fields() {
        let radio = IfStatus { ifindex: 1, present: true, link: true, addressed: false, medium: 2 };
        assert_eq!(radio.word(), 1 | 1 << 8 | 1 << 9 | 2 << 16);
        assert_eq!(IfStatus::from_word(radio.word()), Some(radio));
        assert_eq!(IfStatus::from_word(0), Some(IfStatus::default()));
        let e = Event { kind: event::STATUS, flags: 0, sock: SESSION_SOCK, a: radio.word(), b: 3 };
        assert_eq!(Event::decode(&e.encode()), Some(e));
    }

    #[test]
    fn test_reject_status_word_with_an_unnamed_bit_or_medium() {
        for bit in [11, 12, 15, 18, 24, 31] {
            assert_eq!(IfStatus::from_word(1 << bit), None, "bit {bit}");
        }
        assert_eq!(IfStatus::from_word(3 << 16), None, "a medium nobody named");
    }

    #[test]
    fn test_reject_event_of_unknown_kind_or_dirty_reserved() {
        let mut b = Event { kind: event::READABLE, flags: 0, sock: 1, a: 0, b: 0 }.encode();
        b[0] = event::STATUS + 1;
        assert_eq!(Event::decode(&b), None);
        b[0] = 0;
        assert_eq!(Event::decode(&b), None);
        let mut r = Event { kind: event::CLOSED, flags: 0, sock: 1, a: 1, b: 0 }.encode();
        r[3] = 1;
        assert_eq!(Event::decode(&r), None);
    }
}
