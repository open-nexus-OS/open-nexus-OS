// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: data frames between the air and the network stack, in place: an 802.11 frame becomes
//! an Ethernet frame by twelve bytes written before the packet, and the other way round by a new
//! head in the buffer's head room. What may not reach the stack is refused here: frames of others,
//! frames in the clear on an encrypted network, aggregates built to smuggle one.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/data.rs

use alloc::vec::Vec;
use core::ops::Range;

use crate::addr::Addr;
use crate::cipher::CCMP_HEADER;
use crate::frame::{Header, Kind};

/// Ethernet type of a key frame.
pub const KEY_FRAME: u16 = 0x888e;
/// Bytes of an Ethernet header.
pub const ETHERNET: usize = 14;
/// What stands before an Ethernet type on the air.
const SNAP: [u8; 6] = [0xaa, 0xaa, 0x03, 0, 0, 0];
/// The same for two old protocols (bridged AppleTalk, IPX).
const TUNNEL: [u8; 6] = [0xaa, 0xaa, 0x03, 0, 0, 0xf8];
/// The subtype bit of a data frame without data.
const NO_DATA: u8 = 4;

/// Why a data frame does not reach the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not from our access point, not for us, or our own frame sent back to all.
    NotOurs,
    /// Carries no data.
    Empty,
    /// In the clear on an encrypted network, and not a key frame.
    Unprotected,
    /// Cut, not Ethernet, or an aggregate whose parts go beyond it.
    Malformed,
    /// An aggregate that is a plain packet relabelled (the first part's address is a packet's
    /// header), or one with a key frame inside.
    Smuggled,
}

/// Who may talk to whom, and whether it must be encrypted.
#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub station: Addr,
    pub access_point: Addr,
    /// The pair key is installed.
    pub protected: bool,
}

/// A packet inside an 802.11 frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// Where it lies as an Ethernet frame.
    pub range: Range<usize>,
    pub kind: u16,
}

impl Link {
    /// Turns a decrypted 802.11 data frame into Ethernet frames, in place, and calls `packet` for
    /// each with where it lies. `end` is where the body ends (without the cipher's check).
    pub fn unwrap(
        &self,
        frame: &mut [u8],
        header: &Header,
        end: usize,
        mut packet: impl FnMut(&[u8], Packet),
    ) -> Result<(), Refusal> {
        let ours = header.receiver == self.station || header.receiver.is_group();
        if header.kind != Kind::Data
            || !header.from_ds
            || header.to_ds
            || header.transmitter != self.access_point
            || !ours
            || header.third == self.station
        {
            return Err(Refusal::NotOurs);
        }
        if header.subtype & NO_DATA != 0 {
            return Err(Refusal::Empty);
        }
        let start = header.len + if header.protected { CCMP_HEADER } else { 0 };
        if end > frame.len() || start > end {
            return Err(Refusal::Malformed);
        }
        if header.aggregate {
            return self.split(frame, header, start..end, packet);
        }
        let kind = kind(frame.get(start..end).unwrap_or(&[])).ok_or(Refusal::Malformed)?;
        if self.protected && !header.protected && kind != KEY_FRAME {
            return Err(Refusal::Unprotected);
        }
        let range =
            place(frame, start, end, header.receiver, header.third).ok_or(Refusal::Malformed)?;
        packet(frame, Packet { range, kind });
        Ok(())
    }

    fn split(
        &self,
        frame: &mut [u8],
        header: &Header,
        body: Range<usize>,
        mut packet: impl FnMut(&[u8], Packet),
    ) -> Result<(), Refusal> {
        if self.protected && !header.protected {
            return Err(Refusal::Unprotected);
        }
        if frame.get(body.start..body.start + SNAP.len()) == Some(&SNAP) {
            return Err(Refusal::Smuggled);
        }
        // Checked whole before the first part is handed out: a part is not to be trusted when a
        // later one shows that the frame is not what it says.
        let mut parts: Vec<(Range<usize>, Addr, Addr, u16)> = Vec::new();
        let mut at = body.start;
        while at < body.end {
            let head = frame.get(at..at + ETHERNET).ok_or(Refusal::Malformed)?;
            let (Some(to), Some(from)) = (Addr::read(head, 0), Addr::read(head, 6)) else {
                return Err(Refusal::Malformed);
            };
            let len = usize::from(u16::from_be_bytes([head[12], head[13]]));
            let start = at + ETHERNET;
            let end = start + len;
            if end > body.end {
                return Err(Refusal::Malformed);
            }
            let kind = kind(frame.get(start..end).unwrap_or(&[])).ok_or(Refusal::Malformed)?;
            if kind == KEY_FRAME {
                return Err(Refusal::Smuggled);
            }
            if (to == self.station || to.is_group()) && from != self.station {
                parts.push((start..end, to, from, kind));
            }
            // Every part but the last is filled up to four bytes.
            at = body.start + (end - body.start).next_multiple_of(4);
        }
        for (part, to, from, kind) in parts {
            let range = place(frame, part.start, part.end, to, from).ok_or(Refusal::Malformed)?;
            packet(frame, Packet { range, kind });
        }
        Ok(())
    }
}

/// The Ethernet type of a packet as it stands on the air.
fn kind(body: &[u8]) -> Option<u16> {
    let (head, _) = body.split_first_chunk::<8>()?;
    let known = head[..6] == SNAP || head[..6] == TUNNEL;
    known.then(|| u16::from_be_bytes([head[6], head[7]]))
}

/// Writes the two addresses before the Ethernet type that is already there.
fn place(frame: &mut [u8], start: usize, end: usize, to: Addr, from: Addr) -> Option<Range<usize>> {
    let first = start.checked_sub(6)?;
    let head = frame.get_mut(first..first + 12)?;
    head[..6].copy_from_slice(&to.0);
    head[6..].copy_from_slice(&from.0);
    Some(first..end)
}

/// The most bytes [`Head`] is longer than the twelve it replaces.
pub const HEAD_ROOM: usize = 26 + CCMP_HEADER + SNAP.len() - 12;

/// The 802.11 head of an Ethernet frame to send. It replaces the frame's two addresses: written
/// so that it ends where they ended, it is followed by the Ethernet type and the packet.
#[derive(Clone, Copy, Debug)]
pub struct Head {
    bytes: [u8; HEAD_ROOM + 12],
    len: u8,
    pub tid: u8,
}

impl Head {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&[])
    }
}

impl Link {
    /// The head for `ethernet`. `room` leaves the packet number's eight bytes free behind the
    /// 802.11 header, for a chip that fills them. `None` for a frame without an Ethernet type.
    #[must_use]
    pub fn wrap(&self, ethernet: &[u8], room: bool) -> Option<Head> {
        let (head, packet) = ethernet.split_first_chunk::<ETHERNET>()?;
        let kind = u16::from_be_bytes([head[12], head[13]]);
        if kind < 0x600 {
            return None;
        }
        // Key frames go at the voice priority, where they wait for nothing.
        let tid = if kind == KEY_FRAME { 7 } else { priority(kind, packet) };
        let encrypted = self.protected && kind != KEY_FRAME;
        let mut out = Head { bytes: [0; HEAD_ROOM + 12], len: 0, tid };
        let mut len = 0;
        let mut put = |bytes: &[u8]| {
            if let Some(to) = out.bytes.get_mut(len..len + bytes.len()) {
                to.copy_from_slice(bytes);
                len += bytes.len();
            }
        };
        put(&[0x88, if encrypted { 0x41 } else { 0x01 }, 0, 0]);
        put(&self.access_point.0);
        put(&self.station.0);
        put(&head[..6]);
        put(&[0, 0, tid, 0]);
        if encrypted && room {
            put(&[0; CCMP_HEADER]);
        }
        put(if matches!(kind, 0x80f3 | 0x8137) { &TUNNEL } else { &SNAP });
        out.len = len as u8;
        Some(out)
    }
}

/// The priority of a packet, 0..=7, from the class its IP header names: 0 = ordinary, 1 =
/// background, 6 and 7 = voice and the network's own control.
fn priority(kind: u16, packet: &[u8]) -> u8 {
    let class = match (kind, packet) {
        (0x0800, [_, class, ..]) => class >> 2,
        (0x86dd, [first, second, ..]) => (first & 0x0f) << 2 | second >> 6,
        _ => return 0,
    };
    match class {
        46 | 44 => 6,
        48..=63 => 7,
        class => class >> 3,
    }
}

/// Fragments put together again: at most [`PARTS`] packets at a time, each no longer than a frame
/// may be. The parts must follow each other in number and in packet number, all encrypted or none:
/// a mix is how somebody else's part would get in.
#[derive(Default)]
pub struct Reassembly {
    parts: Vec<Part>,
}

const PARTS: usize = 2;
const WHOLE_MAX: usize = 2304;

struct Part {
    tid: Option<u8>,
    receiver: Addr,
    sequence: u16,
    next: u8,
    /// Packet number and key index of the last part.
    packet: Option<(u64, u8)>,
    bytes: Vec<u8>,
}

impl Reassembly {
    /// Takes a part, decrypted in place; `end` is where its body ends (without the cipher's
    /// check). Returns the whole frame with the last one: the first part's header, then all
    /// bodies, to be unwrapped like any other frame.
    pub fn add(
        &mut self,
        frame: &[u8],
        header: &Header,
        end: usize,
        packet: Option<(u64, u8)>,
    ) -> Option<Vec<u8>> {
        let start = header.len + if header.protected { CCMP_HEADER } else { 0 };
        let known = self.parts.iter().position(|part| {
            part.sequence == header.sequence
                && part.tid == header.tid
                && part.receiver == header.receiver
        });
        if header.fragment == 0 {
            if let Some(known) = known {
                self.parts.remove(known);
            }
            if self.parts.len() >= PARTS {
                self.parts.remove(0);
            }
            let bytes = frame.get(..end).filter(|bytes| bytes.len() <= WHOLE_MAX)?.to_vec();
            self.parts.push(Part {
                tid: header.tid,
                receiver: header.receiver,
                sequence: header.sequence,
                next: 1,
                packet,
                bytes,
            });
            return None;
        }
        let mut part = self.parts.remove(known?);
        let follows = match (part.packet, packet) {
            (None, None) => true,
            (Some((last, key)), Some((this, other))) => this == last + 1 && key == other,
            _ => false,
        };
        let body = frame.get(start..end)?;
        if !follows || header.fragment != part.next || part.bytes.len() + body.len() > WHOLE_MAX {
            return None;
        }
        part.bytes.extend_from_slice(body);
        part.next += 1;
        part.packet = packet;
        if !header.more_fragments {
            return Some(part.bytes);
        }
        self.parts.push(part);
        None
    }

    /// A key changed or the network was left: parts under the old key must not be continued.
    pub fn reset(&mut self) {
        self.parts.clear();
    }
}
