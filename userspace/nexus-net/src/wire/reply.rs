// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: socket contract v2's reply BODIES (RFC-0105 §2) — what follows the 8-byte reply
//! header. ONE definition for the stack (netstackd encodes them) and every client
//! (`nexus_net::client` decodes them):
//!
//! | op | reply body after the header | moved capability |
//! |---|---|---|
//! | `TCP_CONNECT`, `UDP_BIND` | `sock:u32` | the socket object |
//! | `TCP_LISTEN` | `listener:u32` | — |
//! | `TCP_ACCEPT` | `sock:u32`, peer address (20 bytes) | the socket object |
//! | `IF_INFO` | `link:u32` (bit0 up), `mac[6]`, `prefix:u8`, `flags:u8` (1 configured, 2 leased, 4 gateway), `addr[4]`, `gateway[4]`, `dns0[4]`, `dns1[4]`, `ntp0[4]`, `ntp1[4]` (the lease's time servers, option 42; RFC-0131) | — |
//! | `UDP_JOIN`, every other op, every failure | — | — |
//!
//! Decoders take exactly their length (a longer or shorter body is `None`).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (round trips, length rejects)

use super::{WireAddr, ADDR_LEN};

/// Bytes of a reply body that names one socket (`TCP_CONNECT`, `TCP_LISTEN`, `UDP_BIND`).
pub const SOCK_REPLY_LEN: usize = 4;
/// Bytes of `TCP_ACCEPT`'s reply body.
pub const ACCEPT_REPLY_LEN: usize = 4 + ADDR_LEN;
/// Bytes of `IF_INFO`'s reply body.
pub const IF_INFO_REPLY_LEN: usize = 36;
/// `IF_INFO` flags.
pub const IF_CONFIGURED: u8 = 1;
pub const IF_LEASED: u8 = 2;
pub const IF_GATEWAY: u8 = 4;

const _: () = assert!(ACCEPT_REPLY_LEN <= IF_INFO_REPLY_LEN);

/// The socket handle of a `TCP_CONNECT` / `TCP_LISTEN` / `UDP_BIND` reply body.
pub fn decode_sock_reply(body: &[u8]) -> Option<u32> {
    let b: &[u8; SOCK_REPLY_LEN] = body.try_into().ok()?;
    Some(u32::from_le_bytes(*b))
}

/// `TCP_ACCEPT`'s reply body: the socket and the peer address the stack's library holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcceptReply {
    pub sock: u32,
    /// `None` when the stack had no peer to name (tag 0): the caller treats the peer as
    /// unattributable and fails closed.
    pub peer: Option<WireAddr>,
}

impl AcceptReply {
    pub fn decode(body: &[u8]) -> Option<Self> {
        let b: &[u8; ACCEPT_REPLY_LEN] = body.try_into().ok()?;
        let sock = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        Some(Self { sock, peer: WireAddr::decode(&b[4..]).ok() })
    }
}

/// `IF_INFO`'s reply body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IfInfo {
    pub link_up: bool,
    pub mac: [u8; 6],
    pub prefix: u8,
    /// `IF_CONFIGURED | IF_LEASED | IF_GATEWAY`.
    pub flags: u8,
    pub addr: [u8; 4],
    pub gateway: [u8; 4],
    pub dns: [[u8; 4]; 2],
    /// The lease's time servers (option 42; zero = none).
    pub ntp: [[u8; 4]; 2],
}

impl IfInfo {
    /// The address, when the interface has one.
    pub fn configured(&self) -> Option<[u8; 4]> {
        (self.flags & IF_CONFIGURED != 0).then_some(self.addr)
    }

    /// The first name server that is set.
    pub fn dns_server(&self) -> Option<[u8; 4]> {
        self.dns.iter().copied().find(|d| *d != [0; 4])
    }

    pub fn encode(&self) -> [u8; IF_INFO_REPLY_LEN] {
        let mut out = [0u8; IF_INFO_REPLY_LEN];
        out[0..4].copy_from_slice(&u32::from(self.link_up).to_le_bytes());
        out[4..10].copy_from_slice(&self.mac);
        out[10] = self.prefix;
        out[11] = self.flags;
        out[12..16].copy_from_slice(&self.addr);
        out[16..20].copy_from_slice(&self.gateway);
        out[20..24].copy_from_slice(&self.dns[0]);
        out[24..28].copy_from_slice(&self.dns[1]);
        out[28..32].copy_from_slice(&self.ntp[0]);
        out[32..36].copy_from_slice(&self.ntp[1]);
        out
    }

    /// The first time server that is set.
    pub fn time_server(&self) -> Option<[u8; 4]> {
        self.ntp.iter().copied().find(|d| *d != [0; 4])
    }

    pub fn decode(body: &[u8]) -> Option<Self> {
        let b: &[u8; IF_INFO_REPLY_LEN] = body.try_into().ok()?;
        let word = |at: usize| [b[at], b[at + 1], b[at + 2], b[at + 3]];
        Some(Self {
            link_up: u32::from_le_bytes(word(0)) & 1 != 0,
            mac: [b[4], b[5], b[6], b[7], b[8], b[9]],
            prefix: b[10],
            flags: b[11],
            addr: word(12),
            gateway: word(16),
            dns: [word(20), word(24)],
            ntp: [word(28), word(32)],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_bodies_round_trip() {
        assert_eq!(decode_sock_reply(&7u32.to_le_bytes()), Some(7));
        let peer = WireAddr { ip: [10, 0, 2, 15], port: 40_001 };
        let mut body = [0u8; ACCEPT_REPLY_LEN];
        body[..4].copy_from_slice(&9u32.to_le_bytes());
        body[4..].copy_from_slice(&peer.encode());
        assert_eq!(AcceptReply::decode(&body), Some(AcceptReply { sock: 9, peer: Some(peer) }));
        let info = IfInfo {
            link_up: true,
            mac: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
            prefix: 24,
            flags: IF_CONFIGURED | IF_LEASED | IF_GATEWAY,
            addr: [10, 0, 2, 15],
            gateway: [10, 0, 2, 2],
            dns: [[0; 4], [10, 0, 2, 3]],
            ntp: [[10, 0, 2, 2], [0; 4]],
        };
        let back = IfInfo::decode(&info.encode()).expect("decode");
        assert_eq!(back, info);
        assert_eq!(back.configured(), Some([10, 0, 2, 15]));
        assert_eq!(back.dns_server(), Some([10, 0, 2, 3]));
        assert_eq!(back.time_server(), Some([10, 0, 2, 2]));
        // The golden of the grown body: the time servers follow the name servers.
        assert_eq!(&info.encode()[28..36], &[10, 0, 2, 2, 0, 0, 0, 0]);
    }

    #[test]
    fn test_reject_reply_bodies_of_the_wrong_length() {
        assert_eq!(decode_sock_reply(&[1, 2, 3]), None);
        assert_eq!(decode_sock_reply(&[1, 2, 3, 4, 5]), None);
        assert_eq!(AcceptReply::decode(&[0u8; ACCEPT_REPLY_LEN - 1]), None);
        assert_eq!(IfInfo::decode(&[0u8; IF_INFO_REPLY_LEN + 1]), None);
    }

    #[test]
    fn test_reject_unattributable_accept_peer() {
        // Tag 0 (the stack had no peer to name) decodes as no peer: the caller fails closed.
        let body = [0u8; ACCEPT_REPLY_LEN];
        assert_eq!(AcceptReply::decode(&body), Some(AcceptReply { sock: 0, peer: None }));
        assert_eq!(IfInfo::decode(&[0u8; IF_INFO_REPLY_LEN]).and_then(|i| i.configured()), None);
    }
}
