// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: socket contract v2's control frames (RFC-0105 §2) — the ONE definition the stack
//! (netstackd) and every client (`nexus_net::client`) encode and decode. Control travels as
//! `nexus_ipc::exchange` calls on netstackd's request endpoint; bytes never do (they live in the
//! socket objects, `layout`). Little-endian throughout.
//!
//! Frame: `['N','S',2,op, session:u32]` + body. Reply: `['N','S',2,op|0x80,status,0,0,0]` + body.
//! Address: `{tag:u8 (4|6), 0, port:u16, bytes[16]}` — 20 bytes; v6 is refused `UNSUPPORTED` for
//! now (tagged from the first version so enabling it is not a wire change).
//!
//! Every decoder bounds its input before it reads: a frame shorter or longer than its op's body
//! is `None` (the stack answers `MALFORMED`), never a partial parse.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (round trips, every reject); reply bodies in `wire/reply.rs`

mod radio;
mod reply;
mod resolve;
mod state_line;

pub use radio::{decode_radio, decode_radio_reply, encode_radio, RADIO_BODY_LEN};
pub use reply::{
    decode_sock_reply, if_state, medium, AcceptReply, IfInfo, ACCEPT_REPLY_LEN, IF_ADMIN_DOWN,
    IF_CONFIGURED, IF_GATEWAY, IF_INFO_REPLY_LEN, IF_LEASED, NO_TIME, SOCK_REPLY_LEN,
};
pub use resolve::{valid_name, NameError, ResolveBody, LABEL_MAX, NAME_MAX, RESOLVE_HEAD_LEN};
pub use state_line::{medium_name, state_name, AddrSource, Admin, StateLine, STATE_LINE_PREFIX};

/// Frame magic and version.
pub const MAGIC: [u8; 2] = *b"NS";
/// Contract version 2 (RFC-0006's facade wire was version 1 and is deleted).
pub const VERSION: u8 = 2;
/// Request header bytes: magic, version, op, session.
pub const HEADER_LEN: usize = 8;
/// Reply header bytes: magic, version, op|0x80, status, three reserved zero bytes.
pub const REPLY_HEADER_LEN: usize = 8;
/// The reply bit of the op byte.
pub const REPLY: u8 = 0x80;

/// Opens a session; moves the SEND right of the client's event endpoint. Answered on the event
/// endpoint with the session object (`OpenAnswer`).
pub const OP_OPEN: u8 = 1;
/// Closes the sender's session and every socket in it.
pub const OP_CLOSE_SESSION: u8 = 2;
/// TCP connect; the reply moves the socket object.
pub const OP_TCP_CONNECT: u8 = 3;
/// TCP listen.
pub const OP_TCP_LISTEN: u8 = 4;
/// TCP accept (`OK` or `EMPTY`); the reply moves the socket object.
pub const OP_TCP_ACCEPT: u8 = 5;
/// UDP bind; the reply moves the socket object.
pub const OP_UDP_BIND: u8 = 6;
/// FIN after what is committed.
pub const OP_SHUTDOWN: u8 = 7;
/// Closes one socket.
pub const OP_CLOSE: u8 = 8;
/// ICMP echo; the result is a `PING` event.
pub const OP_PING: u8 = 9;
/// The interface's level ([`IfInfo`]): body empty (the interface that leads) or `{ifindex:u8}`.
pub const OP_IF_INFO: u8 = 10;
/// Name resolution of one A record (`ResolveBody`); the result is a `RESOLVED` event.
pub const OP_RESOLVE: u8 = 11;
/// Multicast membership of a fixed-port UDP socket (amendment 2026-12-10, RFC-0128 discovery).
pub const OP_UDP_JOIN: u8 = 12;
/// The driver of the machine's radio (amendment 2026-12-26, `wire/radio.rs`): body the generation
/// the client holds; the reply moves the driver's request endpoint when there is another one.
pub const OP_RADIO: u8 = 13;
/// "Look at my session's sockets": fire-and-forget, no capability, no reply.
pub const OP_KICK: u8 = 15;

/// Status codes (3 = WOULD_BLOCK of v1 is retired: nothing in v2 invites a retry).
pub mod status {
    pub const OK: u8 = 0;
    pub const NOT_FOUND: u8 = 1;
    pub const MALFORMED: u8 = 2;
    pub const IO: u8 = 4;
    /// The protocol gave up (events only).
    pub const TIMED_OUT: u8 = 5;
    pub const DENY: u8 = 6;
    pub const UNSUPPORTED: u8 = 7;
    pub const NO_BUFS: u8 = 8;
    pub const ADDR_IN_USE: u8 = 9;
    pub const NOT_CONNECTED: u8 = 10;
    pub const NO_ADDRESS: u8 = 11;
    pub const EMPTY: u8 = 12;
}

/// TCP connect/listen flags.
pub mod flags {
    pub const NODELAY: u8 = 1;
    pub const KEEPALIVE: u8 = 2;
}

/// Socket buffer sizes are `2^log2` bytes, `log2` in this range (RFC-0105 §2).
pub const LOG2_MIN: u8 = 12;
pub const LOG2_MAX: u8 = 20;
/// Each buffer of a TCP socket. A stream carries one of them per answer time: 64 KiB held the cable
/// at a quarter of what it carries (board, 2026-12-28). The stack pays for both from the call on.
pub const TCP_LOG2_DEFAULT: u8 = 18;
/// Each ring of a UDP socket: datagrams wait there, no window depends on it.
pub const UDP_LOG2_DEFAULT: u8 = 16;
/// A listener's backlog range.
pub const BACKLOG_MAX: u8 = 8;
/// `give_up_ms` 0 means this.
pub const GIVE_UP_DEFAULT_MS: u32 = 10_000;

/// An address on the wire: v4 only for now; the tag reserves v6.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WireAddr {
    pub ip: [u8; 4],
    pub port: u16,
}

/// Bytes of an address on the wire.
pub const ADDR_LEN: usize = 20;
const TAG_V4: u8 = 4;
const TAG_V6: u8 = 6;

/// Why an address did not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddrError {
    /// Not 20 bytes, an unknown tag or a non-zero reserved byte.
    Malformed,
    /// A v6 address: tagged, refused for now.
    Unsupported,
}

impl WireAddr {
    /// Encodes into exactly [`ADDR_LEN`] bytes.
    pub fn encode(&self) -> [u8; ADDR_LEN] {
        let mut out = [0u8; ADDR_LEN];
        out[0] = TAG_V4;
        out[2..4].copy_from_slice(&self.port.to_le_bytes());
        out[4..8].copy_from_slice(&self.ip);
        out
    }

    /// Decodes exactly [`ADDR_LEN`] bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, AddrError> {
        let b: &[u8; ADDR_LEN] = bytes.try_into().map_err(|_| AddrError::Malformed)?;
        if b[1] != 0 {
            return Err(AddrError::Malformed);
        }
        match b[0] {
            TAG_V4 if b[8..].iter().all(|x| *x == 0) => {
                Ok(Self { ip: [b[4], b[5], b[6], b[7]], port: u16::from_le_bytes([b[2], b[3]]) })
            }
            TAG_V6 => Err(AddrError::Unsupported),
            _ => Err(AddrError::Malformed),
        }
    }
}

/// A decoded request header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub op: u8,
    /// The number the process chose at `OPEN` (the RFC-0122 rule: with the kernel's
    /// `sender_service_id` it names the session; never an identity on its own).
    pub session: u32,
}

/// Writes a request header into `out[..HEADER_LEN]`.
pub fn encode_header(out: &mut [u8; HEADER_LEN], op: u8, session: u32) {
    out[0..2].copy_from_slice(&MAGIC);
    out[2] = VERSION;
    out[3] = op;
    out[4..8].copy_from_slice(&session.to_le_bytes());
}

/// The header and the body of a request frame; `None` for another protocol or version.
pub fn decode_header(frame: &[u8]) -> Option<(Header, &[u8])> {
    let (head, body) = frame.split_at_checked(HEADER_LEN)?;
    if head[0..2] != MAGIC || head[2] != VERSION || head[3] & REPLY != 0 {
        return None;
    }
    let session = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    Some((Header { op: head[3], session }, body))
}

/// Writes a reply header into `out[..REPLY_HEADER_LEN]`.
pub fn encode_reply_header(out: &mut [u8; REPLY_HEADER_LEN], op: u8, status: u8) {
    *out = [MAGIC[0], MAGIC[1], VERSION, op | REPLY, status, 0, 0, 0];
}

/// The status and body of a reply to `op`; `None` for another op, protocol or version.
pub fn decode_reply(frame: &[u8], op: u8) -> Option<(u8, &[u8])> {
    let (head, body) = frame.split_at_checked(REPLY_HEADER_LEN)?;
    if head[0..2] != MAGIC || head[2] != VERSION || head[3] != op | REPLY || head[5..] != [0; 3] {
        return None;
    }
    Some((head[4], body))
}

/// `TCP_CONNECT` body: addr, flags, rx_log2, tx_log2, 0, give_up_ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectBody {
    pub addr: WireAddr,
    pub flags: u8,
    pub rx_log2: u8,
    pub tx_log2: u8,
    pub give_up_ms: u32,
}

/// Bytes of a [`ConnectBody`].
pub const CONNECT_BODY_LEN: usize = ADDR_LEN + 8;

/// `TCP_LISTEN` body: addr, backlog, rx_log2, tx_log2, flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListenBody {
    pub addr: WireAddr,
    pub backlog: u8,
    pub rx_log2: u8,
    pub tx_log2: u8,
    pub flags: u8,
}

/// Bytes of a [`ListenBody`].
pub const LISTEN_BODY_LEN: usize = ADDR_LEN + 4;

/// `UDP_BIND` body: addr, rx_log2, tx_log2, two reserved zero bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindBody {
    pub addr: WireAddr,
    pub rx_log2: u8,
    pub tx_log2: u8,
}

/// Bytes of a [`BindBody`].
pub const BIND_BODY_LEN: usize = ADDR_LEN + 4;

/// `PING` body: v4 address, sequence, give_up_ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PingBody {
    pub ip: [u8; 4],
    pub seq: u32,
    pub give_up_ms: u32,
}

/// Bytes of a [`PingBody`].
pub const PING_BODY_LEN: usize = 12;

/// Bytes of a body that names one socket (`TCP_ACCEPT`'s listener, `SHUTDOWN`, `CLOSE`).
pub const SOCK_BODY_LEN: usize = 4;

/// `UDP_JOIN` body: the UDP socket, the v4 group (224.0.0.0/4 only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinBody {
    pub sock: u32,
    pub group: [u8; 4],
}

/// Bytes of a [`JoinBody`].
pub const JOIN_BODY_LEN: usize = 8;

/// `true` for a v4 multicast address (224.0.0.0/4).
pub fn is_multicast_v4(ip: [u8; 4]) -> bool {
    ip[0] & 0xF0 == 0xE0
}

/// A socket size exponent inside the contract's range (0 = `default`).
fn log2_ok(v: u8, default: u8) -> Option<u8> {
    match v {
        0 => Some(default),
        LOG2_MIN..=LOG2_MAX => Some(v),
        _ => None,
    }
}

impl ConnectBody {
    pub fn encode(&self) -> [u8; CONNECT_BODY_LEN] {
        let mut out = [0u8; CONNECT_BODY_LEN];
        out[..ADDR_LEN].copy_from_slice(&self.addr.encode());
        out[ADDR_LEN] = self.flags;
        out[ADDR_LEN + 1] = self.rx_log2;
        out[ADDR_LEN + 2] = self.tx_log2;
        out[ADDR_LEN + 4..].copy_from_slice(&self.give_up_ms.to_le_bytes());
        out
    }

    /// Decodes and normalises (log2 0 → default, give_up 0 → default); `Err` maps to a status.
    pub fn decode(body: &[u8]) -> Result<Self, u8> {
        if body.len() != CONNECT_BODY_LEN || body[ADDR_LEN + 3] != 0 {
            return Err(status::MALFORMED);
        }
        let addr = decode_addr(&body[..ADDR_LEN])?;
        let flags = body[ADDR_LEN];
        if flags & !(flags::NODELAY | flags::KEEPALIVE) != 0 {
            return Err(status::MALFORMED);
        }
        let rx_log2 = log2_ok(body[ADDR_LEN + 1], TCP_LOG2_DEFAULT).ok_or(status::MALFORMED)?;
        let tx_log2 = log2_ok(body[ADDR_LEN + 2], TCP_LOG2_DEFAULT).ok_or(status::MALFORMED)?;
        let raw = u32::from_le_bytes([body[24], body[25], body[26], body[27]]);
        let give_up_ms = if raw == 0 { GIVE_UP_DEFAULT_MS } else { raw };
        Ok(Self { addr, flags, rx_log2, tx_log2, give_up_ms })
    }
}

impl ListenBody {
    pub fn encode(&self) -> [u8; LISTEN_BODY_LEN] {
        let mut out = [0u8; LISTEN_BODY_LEN];
        out[..ADDR_LEN].copy_from_slice(&self.addr.encode());
        out[ADDR_LEN] = self.backlog;
        out[ADDR_LEN + 1] = self.rx_log2;
        out[ADDR_LEN + 2] = self.tx_log2;
        out[ADDR_LEN + 3] = self.flags;
        out
    }

    pub fn decode(body: &[u8]) -> Result<Self, u8> {
        if body.len() != LISTEN_BODY_LEN {
            return Err(status::MALFORMED);
        }
        let addr = decode_addr(&body[..ADDR_LEN])?;
        let backlog = body[ADDR_LEN];
        if backlog == 0 || backlog > BACKLOG_MAX {
            return Err(status::MALFORMED);
        }
        let flags = body[ADDR_LEN + 3];
        if flags & !(flags::NODELAY | flags::KEEPALIVE) != 0 {
            return Err(status::MALFORMED);
        }
        Ok(Self {
            addr,
            backlog,
            rx_log2: log2_ok(body[ADDR_LEN + 1], TCP_LOG2_DEFAULT).ok_or(status::MALFORMED)?,
            tx_log2: log2_ok(body[ADDR_LEN + 2], TCP_LOG2_DEFAULT).ok_or(status::MALFORMED)?,
            flags,
        })
    }
}

impl BindBody {
    pub fn encode(&self) -> [u8; BIND_BODY_LEN] {
        let mut out = [0u8; BIND_BODY_LEN];
        out[..ADDR_LEN].copy_from_slice(&self.addr.encode());
        out[ADDR_LEN] = self.rx_log2;
        out[ADDR_LEN + 1] = self.tx_log2;
        out
    }

    pub fn decode(body: &[u8]) -> Result<Self, u8> {
        if body.len() != BIND_BODY_LEN || body[ADDR_LEN + 2..] != [0, 0] {
            return Err(status::MALFORMED);
        }
        Ok(Self {
            addr: decode_addr(&body[..ADDR_LEN])?,
            rx_log2: log2_ok(body[ADDR_LEN], UDP_LOG2_DEFAULT).ok_or(status::MALFORMED)?,
            tx_log2: log2_ok(body[ADDR_LEN + 1], UDP_LOG2_DEFAULT).ok_or(status::MALFORMED)?,
        })
    }
}

impl PingBody {
    pub fn encode(&self) -> [u8; PING_BODY_LEN] {
        let mut out = [0u8; PING_BODY_LEN];
        out[0..4].copy_from_slice(&self.ip);
        out[4..8].copy_from_slice(&self.seq.to_le_bytes());
        out[8..12].copy_from_slice(&self.give_up_ms.to_le_bytes());
        out
    }

    pub fn decode(body: &[u8]) -> Result<Self, u8> {
        let b: &[u8; PING_BODY_LEN] = body.try_into().map_err(|_| status::MALFORMED)?;
        let raw = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        Ok(Self {
            ip: [b[0], b[1], b[2], b[3]],
            seq: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            give_up_ms: if raw == 0 { GIVE_UP_DEFAULT_MS } else { raw },
        })
    }
}

impl JoinBody {
    pub fn encode(&self) -> [u8; JOIN_BODY_LEN] {
        let mut out = [0u8; JOIN_BODY_LEN];
        out[0..4].copy_from_slice(&self.sock.to_le_bytes());
        out[4..8].copy_from_slice(&self.group);
        out
    }

    /// Decodes exactly [`JOIN_BODY_LEN`] bytes; a group outside 224.0.0.0/4 is `MALFORMED`.
    pub fn decode(body: &[u8]) -> Result<Self, u8> {
        let b: &[u8; JOIN_BODY_LEN] = body.try_into().map_err(|_| status::MALFORMED)?;
        let group = [b[4], b[5], b[6], b[7]];
        if !is_multicast_v4(group) {
            return Err(status::MALFORMED);
        }
        Ok(Self { sock: u32::from_le_bytes([b[0], b[1], b[2], b[3]]), group })
    }
}

/// A body that names one socket handle.
pub fn decode_sock(body: &[u8]) -> Result<u32, u8> {
    let b: &[u8; SOCK_BODY_LEN] = body.try_into().map_err(|_| status::MALFORMED)?;
    Ok(u32::from_le_bytes(*b))
}

fn decode_addr(bytes: &[u8]) -> Result<WireAddr, u8> {
    WireAddr::decode(bytes).map_err(|e| match e {
        AddrError::Malformed => status::MALFORMED,
        AddrError::Unsupported => status::UNSUPPORTED,
    })
}

/// The `OPEN` answer on the event endpoint: `['N','S',2,0x81, session:u32, status, 0, slots:u16,
/// max_sockets:u16]` — 14 bytes; the session object moves with it when the status is `OK`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenAnswer {
    pub session: u32,
    pub status: u8,
    /// Event ring slots of the session object.
    pub slots: u16,
    pub max_sockets: u16,
}

/// Bytes of an [`OpenAnswer`].
pub const OPEN_ANSWER_LEN: usize = 14;

impl OpenAnswer {
    pub fn encode(&self) -> [u8; OPEN_ANSWER_LEN] {
        let mut out = [0u8; OPEN_ANSWER_LEN];
        out[0..2].copy_from_slice(&MAGIC);
        out[2] = VERSION;
        out[3] = OP_OPEN | REPLY;
        out[4..8].copy_from_slice(&self.session.to_le_bytes());
        out[8] = self.status;
        out[10..12].copy_from_slice(&self.slots.to_le_bytes());
        out[12..14].copy_from_slice(&self.max_sockets.to_le_bytes());
        out
    }

    pub fn decode(frame: &[u8]) -> Option<Self> {
        let b: &[u8; OPEN_ANSWER_LEN] = frame.try_into().ok()?;
        if b[0..2] != MAGIC || b[2] != VERSION || b[3] != OP_OPEN | REPLY || b[9] != 0 {
            return None;
        }
        Some(Self {
            session: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            status: b[8],
            slots: u16::from_le_bytes([b[10], b[11]]),
            max_sockets: u16::from_le_bytes([b[12], b[13]]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: WireAddr = WireAddr { ip: [10, 0, 2, 15], port: 8080 };

    #[test]
    fn frames_and_bodies_round_trip() {
        let mut head = [0u8; HEADER_LEN];
        encode_header(&mut head, OP_TCP_CONNECT, 7);
        let c = ConnectBody {
            addr: A,
            flags: flags::NODELAY,
            rx_log2: 14,
            tx_log2: 16,
            give_up_ms: 500,
        };
        let mut frame = head.to_vec();
        frame.extend_from_slice(&c.encode());
        let (h, body) = decode_header(&frame).expect("header");
        assert_eq!(h, Header { op: OP_TCP_CONNECT, session: 7 });
        assert_eq!(ConnectBody::decode(body), Ok(c));
        let l = ListenBody { addr: A, backlog: 4, rx_log2: 16, tx_log2: 16, flags: 0 };
        assert_eq!(ListenBody::decode(&l.encode()), Ok(l));
        let b = BindBody { addr: A, rx_log2: 12, tx_log2: 20 };
        assert_eq!(BindBody::decode(&b.encode()), Ok(b));
        let p = PingBody { ip: [10, 0, 2, 2], seq: 3, give_up_ms: 1000 };
        assert_eq!(PingBody::decode(&p.encode()), Ok(p));
        let j = JoinBody { sock: 0x0102_0304, group: [239, 42, 0, 1] };
        assert_eq!(JoinBody::decode(&j.encode()), Ok(j));
        let o = OpenAnswer { session: 7, status: status::OK, slots: 256, max_sockets: 64 };
        assert_eq!(OpenAnswer::decode(&o.encode()), Some(o));
        let mut reply = [0u8; REPLY_HEADER_LEN];
        encode_reply_header(&mut reply, OP_TCP_CONNECT, status::DENY);
        assert_eq!(decode_reply(&reply, OP_TCP_CONNECT), Some((status::DENY, &[][..])));
    }

    #[test]
    fn zero_sizes_and_give_up_mean_the_defaults() {
        let c = ConnectBody { addr: A, flags: 0, rx_log2: 0, tx_log2: 0, give_up_ms: 0 };
        let d = ConnectBody::decode(&c.encode()).expect("decode");
        assert_eq!(
            (d.rx_log2, d.tx_log2, d.give_up_ms),
            (TCP_LOG2_DEFAULT, TCP_LOG2_DEFAULT, GIVE_UP_DEFAULT_MS)
        );
        let l = ListenBody { addr: A, backlog: 1, rx_log2: 0, tx_log2: 0, flags: 0 };
        let l = ListenBody::decode(&l.encode()).expect("decode");
        assert_eq!((l.rx_log2, l.tx_log2), (TCP_LOG2_DEFAULT, TCP_LOG2_DEFAULT));
        let b = BindBody { addr: A, rx_log2: 0, tx_log2: 0 };
        let b = BindBody::decode(&b.encode()).expect("decode");
        assert_eq!((b.rx_log2, b.tx_log2), (UDP_LOG2_DEFAULT, UDP_LOG2_DEFAULT));
    }

    #[test]
    fn test_reject_frame_of_another_protocol_or_version() {
        let mut head = [0u8; HEADER_LEN];
        encode_header(&mut head, OP_KICK, 1);
        assert!(decode_header(&head).is_some());
        let mut v1 = head;
        v1[2] = 1;
        assert_eq!(decode_header(&v1), None);
        let mut magic = head;
        magic[0] = b'X';
        assert_eq!(decode_header(&magic), None);
        let mut reply_bit = head;
        reply_bit[3] |= REPLY;
        assert_eq!(decode_header(&reply_bit), None);
        assert_eq!(decode_header(&head[..7]), None);
    }

    #[test]
    fn test_reject_body_of_the_wrong_length_or_reserved_bits() {
        let c = ConnectBody { addr: A, flags: 0, rx_log2: 16, tx_log2: 16, give_up_ms: 0 }.encode();
        assert_eq!(ConnectBody::decode(&c[..CONNECT_BODY_LEN - 1]), Err(status::MALFORMED));
        let mut bad_flags = c;
        bad_flags[ADDR_LEN] = 0x80;
        assert_eq!(ConnectBody::decode(&bad_flags), Err(status::MALFORMED));
        let mut bad_log2 = c;
        bad_log2[ADDR_LEN + 1] = 21;
        assert_eq!(ConnectBody::decode(&bad_log2), Err(status::MALFORMED));
        let mut reserved = c;
        reserved[ADDR_LEN + 3] = 1;
        assert_eq!(ConnectBody::decode(&reserved), Err(status::MALFORMED));
        let l = ListenBody { addr: A, backlog: 9, rx_log2: 16, tx_log2: 16, flags: 0 }.encode();
        assert_eq!(ListenBody::decode(&l), Err(status::MALFORMED));
        assert_eq!(decode_sock(&[1, 2, 3]), Err(status::MALFORMED));
    }

    #[test]
    fn test_reject_join_body_of_the_wrong_length_or_a_unicast_group() {
        let j = JoinBody { sock: 1, group: [224, 0, 0, 251] }.encode();
        assert_eq!(JoinBody::decode(&j[..JOIN_BODY_LEN - 1]), Err(status::MALFORMED));
        let mut long = j.to_vec();
        long.push(0);
        assert_eq!(JoinBody::decode(&long), Err(status::MALFORMED));
        for unicast in [[10, 0, 2, 15], [223, 255, 255, 255], [240, 0, 0, 1], [255; 4]] {
            let body = JoinBody { sock: 1, group: unicast }.encode();
            assert_eq!(JoinBody::decode(&body), Err(status::MALFORMED));
        }
        assert!(is_multicast_v4([239, 255, 255, 255]) && !is_multicast_v4([0; 4]));
    }

    #[test]
    fn test_reject_v6_as_unsupported_and_a_dirty_address() {
        let mut v6 = A.encode();
        v6[0] = 6;
        assert_eq!(WireAddr::decode(&v6), Err(AddrError::Unsupported));
        let mut dirty = A.encode();
        dirty[12] = 1;
        assert_eq!(WireAddr::decode(&dirty), Err(AddrError::Malformed));
        let mut reserved = A.encode();
        reserved[1] = 1;
        assert_eq!(WireAddr::decode(&reserved), Err(AddrError::Malformed));
        let b = BindBody { addr: A, rx_log2: 16, tx_log2: 16 };
        let mut frame = b.encode();
        frame[0] = 6;
        assert_eq!(BindBody::decode(&frame), Err(status::UNSUPPORTED));
    }
}
