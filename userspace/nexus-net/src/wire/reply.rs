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
//! | `IF_INFO` | 56 bytes ([`IfInfo`], v2 of the 2026-12-17 amendment): the link word, `mac[6]`, `prefix`, `flags`, `addr`, `gateway`, `dns[2]`, `ntp[2]`, then `state`, `ifindex`, `ifaces`, `medium`, `config:u32`, `lease_server[4]`, `t1_s:u32`, `expiry_s:u32` | — |
//! | `UDP_JOIN`, every other op, every failure | — | — |
//!
//! Decoders take exactly their length (a longer or shorter body is `None`).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below (round trips, length rejects incl. the 36-byte v1 reply)

use super::{WireAddr, ADDR_LEN};

/// Bytes of a reply body that names one socket (`TCP_CONNECT`, `TCP_LISTEN`, `UDP_BIND`).
pub const SOCK_REPLY_LEN: usize = 4;
/// Bytes of `TCP_ACCEPT`'s reply body.
pub const ACCEPT_REPLY_LEN: usize = 4 + ADDR_LEN;
/// Bytes of `IF_INFO`'s reply body (v2; the first 36 are the 2026-12-16 form's).
pub const IF_INFO_REPLY_LEN: usize = 56;
/// `IF_INFO` flags.
pub const IF_CONFIGURED: u8 = 1;
pub const IF_LEASED: u8 = 2;
pub const IF_GATEWAY: u8 = 4;
/// The user switched the interface off, or the stack still waits for that preference.
pub const IF_ADMIN_DOWN: u8 = 8;
/// `t1_s` / `expiry_s` when there is no such time (a declared address, a lease not possessed).
pub const NO_TIME: u32 = 0xFFFF_FFFF;

/// The interface's state: `IF_INFO`'s `state` and `LINK`'s `flags`.
pub mod if_state {
    /// No driver is attached.
    pub const ABSENT: u8 = 0;
    /// No link (or switched off).
    pub const DOWN: u8 = 1;
    /// Link, no address yet.
    pub const ACQUIRING: u8 = 2;
    /// An address is held but not confirmed (the link left, or the lease is revalidated).
    pub const UNVERIFIED: u8 = 3;
    pub const BOUND: u8 = 4;
}

/// What the attached driver's declared row says the interface is.
pub mod medium {
    pub const NOT_SAID: u8 = 0;
    pub const ETHERNET: u8 = 1;
    pub const WLAN: u8 = 2;
}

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
    /// The whole link word: bit0 up, bits 1..=7 the generation, bits 8.. Mbit/s (0 = unknown).
    pub link: u32,
    pub mac: [u8; 6],
    pub prefix: u8,
    /// `IF_CONFIGURED | IF_LEASED | IF_GATEWAY | IF_ADMIN_DOWN`.
    pub flags: u8,
    pub addr: [u8; 4],
    pub gateway: [u8; 4],
    pub dns: [[u8; 4]; 2],
    /// The lease's time servers (option 42; zero = none).
    pub ntp: [[u8; 4]; 2],
    /// One of [`if_state`].
    pub state: u8,
    pub ifindex: u8,
    /// The stack's interface slots.
    pub ifaces: u8,
    /// One of [`medium`].
    pub medium: u8,
    /// Moves with every change of what this reply reports, the two countdowns excepted.
    pub config: u32,
    /// The lease's server (zero = none).
    pub lease_server: [u8; 4],
    /// Seconds to the lease's renewal and to its end, or [`NO_TIME`].
    pub t1_s: u32,
    pub expiry_s: u32,
}

impl IfInfo {
    pub fn link_up(&self) -> bool {
        self.link & 1 != 0
    }

    /// The link's speed in Mbit/s (0 = unknown).
    pub fn mbit(&self) -> u32 {
        self.link >> 8
    }

    /// The address, when the interface has one.
    pub fn configured(&self) -> Option<[u8; 4]> {
        (self.flags & IF_CONFIGURED != 0).then_some(self.addr)
    }

    /// The first name server that is set.
    pub fn dns_server(&self) -> Option<[u8; 4]> {
        self.dns.iter().copied().find(|d| *d != [0; 4])
    }

    /// The first time server that is set.
    pub fn time_server(&self) -> Option<[u8; 4]> {
        self.ntp.iter().copied().find(|d| *d != [0; 4])
    }

    pub fn encode(&self) -> [u8; IF_INFO_REPLY_LEN] {
        let mut out = [0u8; IF_INFO_REPLY_LEN];
        out[0..4].copy_from_slice(&self.link.to_le_bytes());
        out[4..10].copy_from_slice(&self.mac);
        out[10] = self.prefix;
        out[11] = self.flags;
        out[12..16].copy_from_slice(&self.addr);
        out[16..20].copy_from_slice(&self.gateway);
        out[20..24].copy_from_slice(&self.dns[0]);
        out[24..28].copy_from_slice(&self.dns[1]);
        out[28..32].copy_from_slice(&self.ntp[0]);
        out[32..36].copy_from_slice(&self.ntp[1]);
        out[36] = self.state;
        out[37] = self.ifindex;
        out[38] = self.ifaces;
        out[39] = self.medium;
        out[40..44].copy_from_slice(&self.config.to_le_bytes());
        out[44..48].copy_from_slice(&self.lease_server);
        out[48..52].copy_from_slice(&self.t1_s.to_le_bytes());
        out[52..56].copy_from_slice(&self.expiry_s.to_le_bytes());
        out
    }

    pub fn decode(body: &[u8]) -> Option<Self> {
        let b: &[u8; IF_INFO_REPLY_LEN] = body.try_into().ok()?;
        let word = |at: usize| [b[at], b[at + 1], b[at + 2], b[at + 3]];
        Some(Self {
            link: u32::from_le_bytes(word(0)),
            mac: [b[4], b[5], b[6], b[7], b[8], b[9]],
            prefix: b[10],
            flags: b[11],
            addr: word(12),
            gateway: word(16),
            dns: [word(20), word(24)],
            ntp: [word(28), word(32)],
            state: b[36],
            ifindex: b[37],
            ifaces: b[38],
            medium: b[39],
            config: u32::from_le_bytes(word(40)),
            lease_server: word(44),
            t1_s: u32::from_le_bytes(word(48)),
            expiry_s: u32::from_le_bytes(word(52)),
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
        // Synthetic values (TEST-NET-1, a locally administered MAC).
        let info = IfInfo {
            link: 1 | (3 << 1) | (1000 << 8),
            mac: [0x02, 0, 0, 0x12, 0x34, 0x56],
            prefix: 24,
            flags: IF_CONFIGURED | IF_LEASED | IF_GATEWAY,
            addr: [192, 0, 2, 15],
            gateway: [192, 0, 2, 2],
            dns: [[0; 4], [192, 0, 2, 3]],
            ntp: [[192, 0, 2, 2], [0; 4]],
            state: if_state::BOUND,
            ifindex: 0,
            ifaces: 1,
            medium: medium::ETHERNET,
            config: 7,
            lease_server: [192, 0, 2, 2],
            t1_s: 1_800,
            expiry_s: 3_600,
        };
        let back = IfInfo::decode(&info.encode()).expect("decode");
        assert_eq!(back, info);
        assert!(back.link_up());
        assert_eq!(back.mbit(), 1000);
        assert_eq!(back.configured(), Some([192, 0, 2, 15]));
        assert_eq!(back.dns_server(), Some([192, 0, 2, 3]));
        assert_eq!(back.time_server(), Some([192, 0, 2, 2]));
        // The golden of the grown body: v1's 36 bytes stay where they were, v2 follows.
        let bytes = info.encode();
        assert_eq!(&bytes[28..36], &[192, 0, 2, 2, 0, 0, 0, 0]);
        assert_eq!(&bytes[36..40], &[4, 0, 1, 1]);
        assert_eq!(&bytes[40..44], &7u32.to_le_bytes());
        assert_eq!(&bytes[52..56], &3_600u32.to_le_bytes());
    }

    #[test]
    fn test_reject_if_info_reply_of_the_old_length() {
        assert_eq!(IfInfo::decode(&[0u8; 36]), None);
        assert_eq!(IfInfo::decode(&[0u8; 28]), None);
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
