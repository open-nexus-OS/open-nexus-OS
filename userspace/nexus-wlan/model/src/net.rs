// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the network behind a model access point: it gives its one guest an address (DHCP),
//! answers for its router (ARP) and sends an echo back (ICMP). It is the network the simulated
//! radio on QEMU joins; no address in it exists outside.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P3)
//! TEST_COVERAGE: tests/net.rs, through the air and both ciphers

use alloc::vec::Vec;

/// The router, which is also the server that gives addresses, and what answers an echo.
pub const ROUTER: [u8; 4] = [10, 77, 0, 1];
/// The address the guest gets.
pub const GUEST: [u8; 4] = [10, 77, 0, 20];
/// The router's second address. An echo sent to it is answered as any other and is the word that
/// the network is to fall silent for a while ([`Net::take_word`]): what a test on the device can
/// say to the model over nothing but the network itself.
pub const SWITCH: [u8; 4] = [10, 77, 0, 2];
/// Its third. An echo sent to it with the number [`LOOK_NUMBER`] is the word that the station's
/// radio is to look around, and its answer waits until that is over ([`Net::looks`],
/// [`Net::looked`]): who asks knows both ends. Any other number is answered at once, so that the
/// asker's stack can know the address before the word counts.
pub const LOOK: [u8; 4] = [10, 77, 0, 3];
pub const LOOK_NUMBER: u16 = 0x4C4F;
/// The router's address on the wire: what [`AccessPoint::send_data`] sends from.
///
/// [`AccessPoint::send_data`]: crate::access_point::AccessPoint::send_data
pub const ROUTER_MAC: [u8; 6] = [2, 0, 0, 0, 9, 9];

pub const IPV4: u16 = 0x0800;
pub const ARP: u16 = 0x0806;
const LEASE_SECONDS: u32 = 3_600;
const EVERYBODY: [u8; 4] = [255; 4];
const COOKIE: [u8; 4] = [0x63, 0x82, 0x53, 0x63];

/// What the network sends back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub kind: u16,
    pub payload: Vec<u8>,
    /// To every station, under the group's key.
    pub all: bool,
}

/// What the network did, for the tests and the lane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Net {
    /// Addresses handed out.
    pub leases: u32,
    pub echoes: u32,
    /// An echo came for [`SWITCH`] and nobody took note yet.
    word: bool,
    /// The answer to the word for [`LOOK`], until whoever plays the air says that it was done.
    look: Option<Answer>,
}

impl Net {
    /// The guest asked for a look around, and has no answer yet.
    #[must_use]
    pub fn looks(&self) -> bool {
        self.look.is_some()
    }

    /// The look around is over: the answer to send.
    pub fn looked(&mut self) -> Option<Answer> {
        self.look.take()
    }

    /// Once after the guest sent the word ([`SWITCH`]).
    pub fn take_word(&mut self) -> bool {
        core::mem::take(&mut self.word)
    }

    /// An Ethernet payload of the guest arrived.
    pub fn receive(&mut self, kind: u16, payload: &[u8]) -> Option<Answer> {
        match kind {
            ARP => arp(payload),
            IPV4 => self.ipv4(payload),
            _ => None,
        }
    }

    fn ipv4(&mut self, packet: &[u8]) -> Option<Answer> {
        let head = packet.first_chunk::<20>()?;
        let end = usize::from(u16::from_be_bytes([head[2], head[3]]));
        // Without options and whole: nothing else is sent to it.
        let body = packet.get(20..end).filter(|_| head[0] == 0x45)?;
        let from = [head[12], head[13], head[14], head[15]];
        match head[9] {
            1 => {
                // Answered from the address it was sent to.
                let to = [head[16], head[17], head[18], head[19]];
                let own = if [SWITCH, LOOK].contains(&to) { to } else { ROUTER };
                let answer = self.echo(own, from, body);
                if own == LOOK && body.get(6..8) == Some(&LOOK_NUMBER.to_be_bytes()) {
                    self.look = answer;
                    return None;
                }
                self.word |= answer.is_some() && own == SWITCH;
                answer
            }
            17 => self.lease(body),
            _ => None,
        }
    }

    fn echo(&mut self, own: [u8; 4], from: [u8; 4], body: &[u8]) -> Option<Answer> {
        let (head, rest) = body.split_first_chunk::<4>()?;
        if head[0] != 8 {
            return None;
        }
        self.echoes += 1;
        let mut answer = alloc::vec![0, 0, 0, 0];
        answer.extend_from_slice(rest);
        let sum = checksum(&[&answer]);
        answer[2..4].copy_from_slice(&sum.to_be_bytes());
        Some(Answer { kind: IPV4, payload: ip(1, own, from, &answer), all: false })
    }

    fn lease(&mut self, body: &[u8]) -> Option<Answer> {
        let asked = body.get(8..).filter(|_| body[2..4] == 67u16.to_be_bytes())?;
        let options = asked.get(240..).filter(|_| asked[236..240] == COOKIE)?;
        let kind = match option(options, 53)? {
            [1] => 2,
            [3] => match option(options, 50) {
                Some(wanted) if wanted != GUEST => 6,
                _ => {
                    self.leases += 1;
                    5
                }
            },
            _ => return None,
        };
        let mut answer = alloc::vec![0; 236];
        // A reply over Ethernet, with the asker's number and its own address.
        answer[..3].copy_from_slice(&[2, 1, 6]);
        answer[4..8].copy_from_slice(&asked[4..8]);
        answer[28..44].copy_from_slice(&asked[28..44]);
        if kind != 6 {
            answer[16..20].copy_from_slice(&GUEST);
        }
        answer.extend_from_slice(&COOKIE);
        answer.extend_from_slice(&[53, 1, kind]);
        for (code, value) in [
            (54, ROUTER),
            (51, LEASE_SECONDS.to_be_bytes()),
            (1, [255, 255, 255, 0]),
            (3, ROUTER),
            (6, ROUTER),
        ] {
            answer.extend_from_slice(&[code, 4]);
            answer.extend_from_slice(&value);
        }
        answer.push(255);
        Some(Answer { kind: IPV4, payload: udp(67, 68, EVERYBODY, &answer), all: true })
    }
}

/// Who has one of the router's addresses: the router.
fn arp(asked: &[u8]) -> Option<Answer> {
    let asked = asked.first_chunk::<28>()?;
    let wanted = [asked[24], asked[25], asked[26], asked[27]];
    if asked[6..8] != [0, 1] || ![ROUTER, SWITCH, LOOK].contains(&wanted) {
        return None;
    }
    let mut payload = asked[..6].to_vec();
    payload.extend_from_slice(&[0, 2]);
    payload.extend_from_slice(&ROUTER_MAC);
    payload.extend_from_slice(&wanted);
    payload.extend_from_slice(&asked[8..18]);
    Some(Answer { kind: ARP, payload, all: false })
}

fn option(mut options: &[u8], code: u8) -> Option<&[u8]> {
    while let [at, rest @ ..] = options {
        match *at {
            0 => options = rest,
            255 => return None,
            _ => {
                let (value, next) = rest
                    .split_first()
                    .and_then(|(len, rest)| rest.split_at_checked(usize::from(*len)))?;
                if *at == code {
                    return Some(value);
                }
                options = next;
            }
        }
    }
    None
}

/// An IPv4 packet of the router, from its address `own`.
fn ip(protocol: u8, own: [u8; 4], to: [u8; 4], body: &[u8]) -> Vec<u8> {
    let mut packet = alloc::vec![0x45, 0];
    packet.extend_from_slice(&((20 + body.len()) as u16).to_be_bytes());
    packet.extend_from_slice(&[0, 0, 0, 0, 64, protocol, 0, 0]);
    packet.extend_from_slice(&own);
    packet.extend_from_slice(&to);
    let sum = checksum(&[&packet]);
    packet[10..12].copy_from_slice(&sum.to_be_bytes());
    packet.extend_from_slice(body);
    packet
}

fn udp(from: u16, to: u16, whom: [u8; 4], body: &[u8]) -> Vec<u8> {
    let len = ((8 + body.len()) as u16).to_be_bytes();
    let mut datagram = Vec::with_capacity(8 + body.len());
    for word in [from.to_be_bytes(), to.to_be_bytes(), len, [0, 0]] {
        datagram.extend_from_slice(&word);
    }
    datagram.extend_from_slice(body);
    let sum = checksum(&[&ROUTER, &whom, &[0, 17], &len, &datagram]);
    // 0 would say that there is none.
    let sum = if sum == 0 { 0xffff } else { sum };
    datagram[6..8].copy_from_slice(&sum.to_be_bytes());
    ip(17, ROUTER, whom, &datagram)
}

/// The internet checksum over `parts`, each but the last of an even length.
fn checksum(parts: &[&[u8]]) -> u16 {
    let words = parts.iter().flat_map(|part| part.chunks(2));
    let word = |pair: &[u8]| u32::from(pair[0]) << 8 | u32::from(*pair.get(1).unwrap_or(&0));
    let mut sum: u32 = words.map(word).sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}
