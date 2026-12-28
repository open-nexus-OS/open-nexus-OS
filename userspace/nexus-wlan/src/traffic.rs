// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the data path of one association, both ways, as every driver around a chip needs it.
//! IN: a deciphered 802.11 frame finds its place in the order, its parts, and comes out as packets
//! of the stack and key frames of the station. OUT: a packet gets its 802.11 head with the numbers
//! that are counted here. The chip enciphers and deciphers; the driver moves the bytes.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P3)
//! TEST_COVERAGE: tests/traffic.rs; model/tests/ (both ways against the simulated access point)
//!
//! INVARIANTS:
//! - A packet number goes out once under a key: the count starts again with a new pair key only.
//! - Nothing reaches the stack but through [`Link::unwrap`], and only from the network joined.

use alloc::vec::Vec;

use crate::addr::Addr;
use crate::cipher::{ccmp_header, CCMP_HEADER};
use crate::data::{Link, Reassembly, Refusal, ETHERNET, KEY_FRAME, SNAP, TUNNEL};
use crate::frame::Header;
use crate::receive::{Arrival, Drop, Fate, Receive};
use crate::station::Slot;

/// Priorities a frame may have, each with its own sequence.
const PRIORITIES: usize = 8;
/// Bytes of the 802.11 header of every data frame that goes out.
pub const HEADER: usize = 26;
/// The two addresses the head replaces.
const REPLACED: usize = 12;
const HEAD_MAX: usize = HEADER + CCMP_HEADER + SNAP.len();
/// The most bytes [`Head`] is longer than what it replaces.
pub const HEAD_ROOM: usize = HEAD_MAX - REPLACED;
/// Bytes of a management frame's header.
const MANAGEMENT: usize = 24;
const PROTECTED: u8 = 0x40;
/// Key frames go at the voice priority, where they wait for nothing.
const KEY_PRIORITY: u8 = 7;

/// What became of a frame that came in.
#[derive(Debug)]
pub enum Got<'a> {
    /// An Ethernet frame for the stack.
    Packet(&'a [u8]),
    /// A key frame's body, for the station. `protected`: it came encrypted.
    Key {
        frame: &'a [u8],
        protected: bool,
    },
    Dropped(Drop),
    Refused(Refusal),
}

/// Takes what came out of the path.
pub type Out<'a> = &'a mut dyn FnMut(Got<'_>);

/// What stands before a packet on the air: the 802.11 header, the cipher's, the packet's kind. It
/// replaces the Ethernet frame's two addresses; the Ethernet type and the packet follow it.
#[derive(Clone, Copy, Debug)]
pub struct Head {
    bytes: [u8; HEAD_MAX],
    len: u8,
    /// The priority, 0..=7.
    pub tid: u8,
    pub sequence: u16,
    /// To be enciphered under the pair key, with this packet number.
    pub packet: Option<u64>,
}

impl Head {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&[])
    }
}

/// The numbers of a management frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Numbers {
    pub sequence: u16,
    pub packet: Option<u64>,
}

struct Held {
    frame: Vec<u8>,
    header: Header,
    packet: Option<(u64, u8)>,
}

/// See the module.
#[derive(Default)]
pub struct Traffic {
    order: Receive<Held>,
    unwrap: Unwrap,
    sequences: [u16; PRIORITIES],
    management: u16,
    /// The last packet number under the pair key.
    packet: u64,
}

#[derive(Default)]
struct Unwrap {
    link: Option<Link>,
    parts: Reassembly,
}

impl Traffic {
    /// The station talks to `access_point` from here on, or to nobody: what is held is dropped,
    /// what was counted for it is forgotten.
    pub fn partner(&mut self, station: Addr, access_point: Option<Addr>, out: Out<'_>) {
        let link = self.unwrap.link;
        if let (Some(link), Some(access_point)) = (&link, access_point) {
            if (link.station, link.access_point) == (station, access_point) {
                return;
            }
        }
        self.order.reset(&mut |_, fate| {
            if let Fate::Drop(why) = fate {
                out(Got::Dropped(why));
            }
        });
        self.unwrap.parts.reset();
        self.unwrap.link =
            access_point.map(|access_point| Link { station, access_point, protected: false });
    }

    /// The chip has a new key; frames count above `packet` only.
    pub fn installed(&mut self, slot: Slot, packet: u64, out: Out<'_>) {
        let index = match slot {
            Slot::Pair => 0,
            Slot::Group(index) => index,
            // The station checks those frames by itself.
            Slot::Management(_) => return,
        };
        let unwrap = &mut self.unwrap;
        self.order.installed(index, packet, &mut |held, fate| unwrap.done(held, fate, out));
        if index == 0 {
            self.packet = 0;
            unwrap.parts.reset();
            if let Some(link) = &mut unwrap.link {
                link.protected = true;
            }
        }
    }

    /// The chip has no key any more.
    pub fn removed(&mut self) {
        self.unwrap.parts.reset();
        if let Some(link) = &mut self.unwrap.link {
            link.protected = false;
        }
    }

    /// Frames of `flow` come in aggregates, from `start`, at most `size` ahead.
    pub fn aggregate(&mut self, flow: u8, start: u16, size: u16, out: Out<'_>) {
        let unwrap = &mut self.unwrap;
        self.order.open(flow, start, size, &mut |held, fate| unwrap.done(held, fate, out));
    }

    pub fn stop_aggregate(&mut self, flow: u8, out: Out<'_>) {
        let unwrap = &mut self.unwrap;
        self.order.close(flow, &mut |held, fate| unwrap.done(held, fate, out));
    }

    /// The access point gave up what is missing before `start` ([`crate::frame::gave_up`]).
    pub fn gave_up(&mut self, flow: u8, start: u16, now: u64, out: Out<'_>) {
        let unwrap = &mut self.unwrap;
        self.order.advance(flow, start, now, &mut |held, fate| unwrap.done(held, fate, out));
    }

    /// Whose frames are taken.
    #[must_use]
    pub fn access_point(&self) -> Option<Addr> {
        self.unwrap.link.map(|link| link.access_point)
    }

    /// A data frame came in: deciphered, the cipher's header still in its place, its check gone.
    pub fn accept(&mut self, frame: Vec<u8>, header: Header, now: u64, out: Out<'_>) {
        if self.access_point() != Some(header.transmitter) {
            return out(Got::Refused(Refusal::NotOurs));
        }
        let Some(arrival) = Arrival::read(&header, frame.get(header.len..).unwrap_or_default())
        else {
            return out(Got::Refused(Refusal::Malformed));
        };
        let held = Held { frame, header, packet: arrival.packet };
        let unwrap = &mut self.unwrap;
        self.order.accept(arrival, held, now, &mut |held, fate| unwrap.done(held, fate, out));
    }

    /// Gathered frames that did not come before their place was given up.
    #[must_use]
    pub fn missing(&self) -> u64 {
        self.order.missing()
    }

    /// When [`Traffic::tick`] is to be called.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        self.order.next_deadline()
    }

    /// Gives up the frames that were waited for long enough.
    pub fn tick(&mut self, now: u64, out: Out<'_>) {
        let unwrap = &mut self.unwrap;
        self.order.tick(now, &mut |held, fate| unwrap.done(held, fate, out));
    }

    // ---- out ----------------------------------------------------------------------------------

    /// The head for an Ethernet frame of the stack. `None`: no network, or no Ethernet type.
    pub fn send(&mut self, ethernet: &[u8]) -> Option<Head> {
        let (head, packet) = ethernet.split_first_chunk::<ETHERNET>()?;
        let kind = u16::from_be_bytes([head[12], head[13]]);
        let to = Addr::read(head, 0)?;
        let link = self.unwrap.link?;
        if kind < 0x600 {
            return None;
        }
        Some(self.head(&link, to, kind, priority(kind, packet), link.protected))
    }

    /// The head for a key frame; [`KEY_FRAME`] and the frame follow it. `None`: no network.
    pub fn send_key(&mut self, protected: bool) -> Option<Head> {
        let link = self.unwrap.link?;
        Some(self.head(&link, link.access_point, KEY_FRAME, KEY_PRIORITY, protected))
    }

    /// Numbers a management frame; `protected` = the room for the cipher's header is made and
    /// filled. `None` for what is no management frame.
    pub fn send_management(&mut self, frame: &mut Vec<u8>, protected: bool) -> Option<Numbers> {
        if frame.len() < MANAGEMENT {
            return None;
        }
        let sequence = next(&mut self.management);
        frame[22..MANAGEMENT].copy_from_slice(&(sequence << 4).to_le_bytes());
        let packet = protected.then(|| self.number());
        if let Some(packet) = packet {
            frame[1] |= PROTECTED;
            frame.splice(MANAGEMENT..MANAGEMENT, ccmp_header(packet, 0));
        }
        Some(Numbers { sequence, packet })
    }

    fn number(&mut self) -> u64 {
        self.packet += 1;
        self.packet
    }

    fn head(&mut self, link: &Link, to: Addr, kind: u16, tid: u8, cipher: bool) -> Head {
        let sequence = self.sequences.get_mut(usize::from(tid)).map_or(0, next);
        let packet = cipher.then(|| self.number());
        let mut head = Head { bytes: [0; HEAD_MAX], len: 0, tid, sequence, packet };
        head.put(&[0x88, if cipher { PROTECTED | 1 } else { 1 }, 0, 0]);
        head.put(&link.access_point.0);
        head.put(&link.station.0);
        head.put(&to.0);
        head.put(&(sequence << 4).to_le_bytes());
        head.put(&[tid, 0]);
        if let Some(packet) = packet {
            head.put(&ccmp_header(packet, 0));
        }
        head.put(if matches!(kind, 0x80f3 | 0x8137) { &TUNNEL } else { &SNAP });
        head
    }
}

impl Head {
    fn put(&mut self, bytes: &[u8]) {
        let at = usize::from(self.len);
        if let Some(to) = self.bytes.get_mut(at..at + bytes.len()) {
            to.copy_from_slice(bytes);
            self.len += bytes.len() as u8;
        }
    }
}

/// The next number of a sequence.
fn next(sequence: &mut u16) -> u16 {
    let this = *sequence;
    *sequence = this.wrapping_add(1) & 0xfff;
    this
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

impl Unwrap {
    /// A frame came out of the order.
    fn done(&mut self, held: Held, fate: Fate, out: Out<'_>) {
        if let Fate::Drop(why) = fate {
            return out(Got::Dropped(why));
        }
        let Held { mut frame, mut header, packet } = held;
        let Some(link) = self.link else { return };
        if header.fragment != 0 || header.more_fragments {
            match self.parts.add(&frame, &header, frame.len(), packet) {
                Some(whole) => frame = whole,
                None => return,
            }
            header.fragment = 0;
        }
        let end = frame.len();
        let protected = header.protected;
        let result = link.unwrap(&mut frame, &header, end, |frame, packet| {
            let Some(ethernet) = frame.get(packet.range) else { return };
            if packet.kind == KEY_FRAME {
                out(Got::Key { frame: ethernet.get(ETHERNET..).unwrap_or_default(), protected });
            } else {
                out(Got::Packet(ethernet));
            }
        });
        if let Err(why) = result {
            out(Got::Refused(why));
        }
    }
}
