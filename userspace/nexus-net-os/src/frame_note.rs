// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the NIC's DHCP frames as notes the caller prints — the stack's hops of the
//! `net-lease` chain (N2 sent, N5 read; `tools/nx/chains/net-lease.txt`, TASK-0138 P2): each
//! as its direction, its number (the frame count the driver's hops share), its DHCP message
//! type and, received, the library's checks as yes/no — never an address, a port of a peer or
//! a payload byte.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the unit tests below (a synthetic OFFER, the bound, `test_reject_*` for a
//!   short, fragmented, non-BOOTP or option-less frame)
//!
//! INVARIANTS:
//! - Bounded: at most [`NOTES_MAX`] notes wait; one more is counted in `lost`, never stored.
//! - The classifier reads only inside the slice it is given and never panics: a short or
//!   malformed frame is "not DHCP".

use nexus_driverkit::netring::hops::FrameSum;

use crate::dhcp::lease;

/// Notes that wait for the caller.
pub const NOTES_MAX: usize = 16;

const ETHER_HEADER: usize = 14;
const ETHERTYPE_IPV4: u16 = 0x0800;
const PROTO_UDP: u8 = 17;
const UDP_HEADER: usize = 8;
const BOOTPS: u16 = 67;
const BOOTPC: u16 = 68;

/// The direction of a noted frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Rx,
    Tx,
}

/// One noted frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameNote {
    pub dir: Dir,
    /// The frame's number in its direction since attach (1 = the first).
    pub n: u64,
    pub ethertype: u16,
    pub len: usize,
    /// Option 53 of a DHCP frame.
    pub dhcp: Option<u8>,
    /// The DHCP transaction id (random per transaction, identifies nobody): which request an
    /// answer belongs to.
    pub xid: Option<u32>,
    /// [`digest`] of the frame as the stack wrote or read it — the driver's hop carries the
    /// same sum of the same frame, so a difference names where the bytes changed.
    pub sum: u32,
    /// What the library checks before it looks at a received DHCP frame (`None` for others).
    pub check: Option<Check>,
}

/// The checks a received DHCP frame passes before the library's client reads it — each a
/// yes/no, never the value checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Check {
    /// The IPv4 header checksum holds.
    pub ip_sum: bool,
    /// The UDP checksum holds (or is not used).
    pub udp_sum: bool,
    /// `chaddr` is the NIC's own address.
    pub chaddr_own: bool,
    /// The Ethernet destination.
    pub eth: EthDst,
    /// BOOTREPLY over Ethernet: `op` 2, `htype` 1, `hlen` 6.
    pub reply: bool,
    /// Option 54 is there with four bytes.
    pub server_id: bool,
    /// `yiaddr` is a unicast address (not 0, not broadcast, not multicast).
    pub yiaddr_unicast: bool,
    /// `xid` equals the last DHCP frame sent (`None` = nothing sent yet).
    pub xid_match: Option<bool>,
    /// Byte for byte the previous received DHCP frame (a stale read repeats one).
    pub repeat: bool,
}

/// Where a received frame was sent to, relative to the NIC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EthDst {
    Own,
    Broadcast,
    Other,
}

/// What a received DHCP frame is compared with — compared, never stored in a note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// The NIC's address.
    pub own: [u8; 6],
    /// The `xid` of the last DHCP frame sent.
    pub xid: Option<u32>,
    /// The [`digest`] of the last DHCP frame received.
    pub last_rx: Option<u32>,
}

/// The frame sum both sides of the device ring compute (driverkit's [`FrameSum`]).
pub fn digest(frame: &[u8]) -> u32 {
    FrameSum::of(frame)
}

/// The notes since the caller last took them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Notes {
    held: [Option<FrameNote>; NOTES_MAX],
    len: usize,
    /// Notes that found no room.
    pub lost: u32,
}

impl Notes {
    /// Records a DHCP frame; a received one is checked against `seen`.
    pub fn note(&mut self, dir: Dir, n: u64, frame: &[u8], seen: Seen) {
        let dhcp = dhcp_type(frame);
        if dhcp.is_none() {
            return;
        }
        let check = match (dir, dhcp) {
            (Dir::Rx, Some(_)) => check(frame, seen),
            _ => None,
        };
        let note = FrameNote {
            dir,
            n,
            ethertype: ethertype(frame),
            len: frame.len(),
            dhcp,
            xid: dhcp_xid(frame),
            sum: digest(frame),
            check,
        };
        match self.held.get_mut(self.len) {
            Some(slot) => {
                *slot = Some(note);
                self.len += 1;
            }
            None => self.lost = self.lost.saturating_add(1),
        }
    }

    /// The notes in the order they were made.
    pub fn iter(&self) -> impl Iterator<Item = &FrameNote> {
        self.held[..self.len].iter().flatten()
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0 && self.lost == 0
    }
}

/// The frame's EtherType (0 = shorter than an Ethernet header).
pub fn ethertype(frame: &[u8]) -> u16 {
    frame.get(12..14).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]))
}

/// The DHCP message type (option 53) of an unfragmented IPv4/UDP frame between ports 67 and 68.
pub fn dhcp_type(frame: &[u8]) -> Option<u8> {
    if ethertype(frame) != ETHERTYPE_IPV4 {
        return None;
    }
    let ip = frame.get(ETHER_HEADER..)?;
    let (&vihl, _) = ip.split_first()?;
    let ihl = usize::from(vihl & 0x0f) * 4;
    if vihl >> 4 != 4 || ihl < 20 || *ip.get(9)? != PROTO_UDP {
        return None;
    }
    let frag = ip.get(6..8)?;
    if u16::from_be_bytes([frag[0], frag[1]]) & 0x3fff != 0 {
        return None;
    }
    let udp = ip.get(ihl..)?;
    let ports = udp.get(..4)?;
    let (src, dst) =
        (u16::from_be_bytes([ports[0], ports[1]]), u16::from_be_bytes([ports[2], ports[3]]));
    let bootp = |p: u16| p == BOOTPS || p == BOOTPC;
    if !bootp(src) || !bootp(dst) {
        return None;
    }
    let message = lease::parse(udp.get(UDP_HEADER..)?).ok()?.message_type;
    (message != 0).then_some(message)
}

/// The ones' complement sum of `bytes` (odd length: a zero byte appended), folded.
fn sum(mut acc: u32, bytes: &[u8]) -> u32 {
    let (pairs, rest) = bytes.as_chunks::<2>();
    for p in pairs {
        acc += u32::from(u16::from_be_bytes(*p));
    }
    if let [last] = rest {
        acc += u32::from(*last) << 8;
    }
    while acc > 0xffff {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    acc
}

/// The DHCP payload (the BOOTP message) of a frame `dhcp_type` accepted.
fn bootp(frame: &[u8]) -> Option<&[u8]> {
    let ip = frame.get(ETHER_HEADER..)?;
    let ihl = usize::from(ip.first()? & 0x0f) * 4;
    ip.get(ihl + UDP_HEADER..)
}

/// The `xid` of a DHCP frame.
pub fn dhcp_xid(frame: &[u8]) -> Option<u32> {
    dhcp_type(frame)?;
    let x = bootp(frame)?.get(4..8)?;
    Some(u32::from_be_bytes([x[0], x[1], x[2], x[3]]))
}

/// The library's checks of a received DHCP frame (`dhcp_type` said it is one), in its order:
/// the checksums, the BOOTP header, `chaddr`, `xid`, the server identifier, `yiaddr` — and the
/// Ethernet destination. `None` = a length does not fit the frame.
pub fn check(frame: &[u8], seen: Seen) -> Option<Check> {
    let own = seen.own;
    let ip = frame.get(ETHER_HEADER..)?;
    let ihl = usize::from(ip.first()? & 0x0f) * 4;
    let header = ip.get(..ihl)?;
    let total = usize::from(u16::from_be_bytes([*ip.get(2)?, *ip.get(3)?]));
    let udp = ip.get(ihl..total)?;
    let udp_len = usize::from(u16::from_be_bytes([*udp.get(4)?, *udp.get(5)?]));
    let segment = udp.get(..udp_len)?;
    let used = segment.get(6..8)? != [0, 0];
    let pseudo = {
        let mut p = [0u8; 12];
        p[..8].copy_from_slice(header.get(12..20)?);
        p[9] = PROTO_UDP;
        p[10..12].copy_from_slice(&(udp_len as u16).to_be_bytes());
        p
    };
    let chaddr = segment.get(UDP_HEADER + 28..UDP_HEADER + 34)?;
    let msg = segment.get(UDP_HEADER..)?;
    let facts = lease::parse(msg).ok()?;
    let xid = u32::from_be_bytes([*msg.get(4)?, *msg.get(5)?, *msg.get(6)?, *msg.get(7)?]);
    let dst = frame.get(..6)?;
    let eth = if dst == own {
        EthDst::Own
    } else if dst == [0xff; 6] {
        EthDst::Broadcast
    } else {
        EthDst::Other
    };
    let y = facts.your_ip;
    Some(Check {
        ip_sum: sum(0, header) == 0xffff,
        udp_sum: !used || sum(sum(0, &pseudo), segment) == 0xffff,
        chaddr_own: chaddr == own,
        eth,
        reply: msg.get(..3)? == [2, 1, 6],
        server_id: facts.server.is_some(),
        yiaddr_unicast: y != [0; 4] && y != [255; 4] && !(224..=239).contains(&y[0]),
        xid_match: seen.xid.map(|x| x == xid),
        repeat: seen.last_rx == Some(digest(frame)),
    })
}

/// The name of a DHCP message type (RFC 2132 §9.6).
pub fn dhcp_name(message: u8) -> &'static str {
    match message {
        1 => "discover",
        2 => "offer",
        3 => "request",
        4 => "decline",
        5 => "ack",
        6 => "nak",
        7 => "release",
        8 => "inform",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic DHCP frame (all-zero addresses) with option 53 = `message`.
    fn dhcp_frame(message: u8, src: u16, dst: u16) -> alloc::vec::Vec<u8> {
        let mut f = alloc::vec![0u8; ETHER_HEADER];
        f[12..14].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        let mut ip = alloc::vec![0u8; 20];
        ip[0] = 0x45;
        let total = (20 + UDP_HEADER + 244) as u16;
        ip[2..4].copy_from_slice(&total.to_be_bytes());
        ip[9] = PROTO_UDP;
        f.extend_from_slice(&ip);
        f.extend_from_slice(&src.to_be_bytes());
        f.extend_from_slice(&dst.to_be_bytes());
        f.extend_from_slice(&((UDP_HEADER + 244) as u16).to_be_bytes());
        f.extend_from_slice(&[0; 2]);
        let mut bootp = alloc::vec![0u8; 240];
        bootp[236..240].copy_from_slice(&[99, 130, 83, 99]);
        bootp.extend_from_slice(&[53, 1, message, 255]);
        f.extend_from_slice(&bootp);
        f
    }

    #[test]
    fn frame_note_reads_an_offer() {
        let f = dhcp_frame(2, BOOTPS, BOOTPC);
        assert_eq!(dhcp_type(&f), Some(2));
        assert_eq!(dhcp_name(2), "offer");
        let mut notes = Notes::default();
        notes.note(Dir::Rx, 40, &f, Seen::default());
        let n = notes.iter().next().copied();
        // The synthetic frame's IP checksum is 0 (wrong), its UDP checksum unused.
        let check = Some(Check {
            ip_sum: false,
            udp_sum: true,
            chaddr_own: true,
            // All-zero destination and `own`: compared equal.
            eth: EthDst::Own,
            reply: false,
            server_id: false,
            yiaddr_unicast: false,
            xid_match: None,
            repeat: false,
        });
        assert_eq!(
            n,
            Some(FrameNote {
                dir: Dir::Rx,
                n: 40,
                ethertype: 0x0800,
                len: f.len(),
                dhcp: Some(2),
                xid: dhcp_xid(&f),
                sum: digest(&f),
                check
            })
        );
    }

    #[test]
    fn frame_note_checks_sums_and_chaddr() {
        let own = [2, 0, 0, 0, 0, 1];
        let mut f = dhcp_frame(2, BOOTPS, BOOTPC);
        let ip = ETHER_HEADER;
        let s = !sum(0, &f[ip..ip + 20]) as u16;
        f[ip + 10..ip + 12].copy_from_slice(&s.to_be_bytes());
        let chaddr = ip + 20 + UDP_HEADER + 28;
        f[chaddr..chaddr + 6].copy_from_slice(&own);
        let udp = ip + 20;
        let mut pseudo = [0u8; 12];
        pseudo[9] = PROTO_UDP;
        pseudo[10..12].copy_from_slice(&f[udp + 4..udp + 6]);
        let u = !sum(sum(0, &pseudo), &f[udp..]) as u16;
        f[udp + 6..udp + 8].copy_from_slice(&u.to_be_bytes());
        let seen = Seen { own, xid: Some(0), last_rx: None };
        let c = check(&f, seen).unwrap();
        assert!(c.ip_sum && c.udp_sum && c.chaddr_own);
        assert_eq!((c.eth, c.xid_match), (EthDst::Other, Some(true)));
        let mut bent = f.clone();
        bent[udp + 8 + 100] ^= 1;
        let c = check(&bent, Seen::default()).unwrap();
        assert!(c.ip_sum && !c.udp_sum && !c.chaddr_own);
        assert_eq!(c.xid_match, None);
    }

    #[test]
    fn frame_note_checks_the_bootp_reply() {
        let own = [2, 0, 0, 0, 0, 1];
        let mut f = dhcp_frame(2, BOOTPS, BOOTPC);
        f[..6].copy_from_slice(&own);
        let m = ETHER_HEADER + 20 + UDP_HEADER;
        f[m..m + 3].copy_from_slice(&[2, 1, 6]);
        f[m + 4..m + 8].copy_from_slice(&7u32.to_be_bytes());
        f[m + 16..m + 20].copy_from_slice(&[10, 0, 0, 9]);
        let opts = f.len() - 1;
        f.truncate(opts);
        f.extend_from_slice(&[54, 4, 10, 0, 0, 1, 255]);
        let total = (f.len() - ETHER_HEADER) as u16;
        f[ETHER_HEADER + 2..ETHER_HEADER + 4].copy_from_slice(&total.to_be_bytes());
        let udp_len = total - 20;
        f[ETHER_HEADER + 24..ETHER_HEADER + 26].copy_from_slice(&udp_len.to_be_bytes());
        assert_eq!(dhcp_xid(&f), Some(7));
        let c = check(&f, Seen { own, xid: Some(8), last_rx: None }).unwrap();
        assert_eq!(c.eth, EthDst::Own);
        assert!(c.reply && c.server_id && c.yiaddr_unicast);
        assert_eq!(c.xid_match, Some(false));
        assert!(!c.repeat);
        let again = check(&f, Seen { own, xid: None, last_rx: Some(digest(&f)) }).unwrap();
        assert!(again.repeat);
    }

    #[test]
    fn frame_note_keeps_dhcp_frames_only() {
        let mut notes = Notes::default();
        let arp = {
            let mut f = alloc::vec![0u8; 60];
            f[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
            f
        };
        for n in 1..=4 {
            notes.note(Dir::Tx, n, &arp, Seen::default());
        }
        assert_eq!(notes.iter().count(), 0);
        notes.note(Dir::Tx, 5, &dhcp_frame(1, BOOTPC, BOOTPS), Seen::default());
        assert_eq!(notes.iter().map(|n| n.n).collect::<alloc::vec::Vec<_>>(), [5]);
    }

    #[test]
    fn frame_note_is_bounded() {
        let f = dhcp_frame(1, BOOTPC, BOOTPS);
        let mut notes = Notes::default();
        for n in 0..NOTES_MAX as u64 + 3 {
            notes.note(Dir::Tx, n + 100, &f, Seen::default());
        }
        assert_eq!(notes.iter().count(), NOTES_MAX);
        assert_eq!(notes.lost, 3);
    }

    #[test]
    fn test_reject_frame_note_short_or_odd_frames() {
        let f = dhcp_frame(2, BOOTPS, BOOTPC);
        for cut in 0..f.len() - 1 {
            // Every prefix without END is "not DHCP", never a panic.
            assert_eq!(dhcp_type(&f[..cut]), None, "cut at {cut}");
        }
        let mut frag = f.clone();
        frag[ETHER_HEADER + 6] = 0x20; // more fragments
        assert_eq!(dhcp_type(&frag), None);
        assert_eq!(dhcp_type(&dhcp_frame(2, 53, BOOTPC)), None);
        let mut no_type = f.clone();
        let opts = no_type.len() - 4;
        no_type[opts] = 0; // option 53 becomes padding
        assert_eq!(dhcp_type(&no_type), None);
        assert_eq!(ethertype(&[0u8; 5]), 0);
    }
}
