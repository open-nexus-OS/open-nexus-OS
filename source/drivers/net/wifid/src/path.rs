// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The frames of the network that is joined, both ways, between the chip and the library's data
//! path (`nexus_wlan::traffic`). The chip enciphers and deciphers data; it leaves protected
//! management frames to software, which is why the pair key is held here too.
//!
//! INVARIANTS:
//! - A frame that says it is protected and was opened by nobody goes no further.
//! - A frame never waits here: without room the stack keeps it, a management frame is lost.

use alloc::vec::Vec;

use nexus_wlan::addr::Addr;
use nexus_wlan::cipher::{ccmp_open, ccmp_seal, read_ccmp_header, CCMP_CHECK, CCMP_HEADER};
use nexus_wlan::crypto::Secret;
use nexus_wlan::data::KEY_FRAME;
use nexus_wlan::frame::{gave_up, Header, Kind};
use nexus_wlan::rates::Generation;
use nexus_wlan::receive::Drop;
use nexus_wlan::station::{Partner, Slot};
use nexus_wlan::traffic::{Got, Head, Out, Traffic, HEADER};
use wlan_chip::association;
use wlan_chip::bus::{Bus, Io};
use wlan_chip::reception::Frame;
use wlan_chip::transmit::{About, Class, Gathered, Outgoing, FRAME_MAX};
use wlan_chip::Error;

/// Bytes of a management frame's header.
const MANAGEMENT: usize = 24;
/// The two addresses the head of a data frame replaces.
const REPLACED: usize = 12;
/// The checksum behind every frame that comes in.
const CHECKSUM: usize = 4;
/// How long a frame of the station waits for room in the chip.
const ROOM_US: u32 = 10_000;

/// What did not go through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    /// Protected, and no key opened it.
    pub closed: u64,
    /// The same frame again: the other side missed that it had arrived.
    pub repeats: u64,
    /// Its place in the order was given up before it came.
    pub late: u64,
    /// Gathered frames that did not come before their place was given up.
    pub missing: u64,
    /// Any other reason of the order: a packet number that was used, a key for others, a part.
    pub dropped: u64,
    /// Not of this network, or it lies about itself.
    pub refused: u64,
    /// Frames of the station without room, a channel or a key.
    pub unsent: u64,
}

/// See the module.
pub struct Path {
    traffic: Traffic,
    out: Outgoing,
    five: bool,
    ldpc: bool,
    /// The other side takes data gathered.
    newer: bool,
    spacing: u8,
    pair: Option<Secret<16>>,
    /// By priority: the most frames in one piece the other side agreed to.
    gathers: [Option<u8>; 8],
    /// Ethernet frames for the stack, and key frames for the station.
    packets: Vec<Vec<u8>>,
    keys: Vec<(Vec<u8>, bool)>,
    lost: Lost,
}

impl Path {
    pub fn new(out: Outgoing) -> Self {
        Self {
            traffic: Traffic::default(),
            out,
            five: false,
            ldpc: false,
            newer: false,
            spacing: 0,
            pair: None,
            gathers: [None; 8],
            packets: Vec::new(),
            keys: Vec::new(),
            lost: Lost::default(),
        }
    }

    /// What goes out next.
    pub fn out(&mut self) -> &mut Outgoing {
        &mut self.out
    }

    pub fn lost(&self) -> Lost {
        Lost { missing: self.traffic.missing(), ..self.lost }
    }

    /// A frame of the station did not go: no channel, or the rules.
    pub fn unsent(&mut self) {
        self.lost.unsent += 1;
    }

    /// When [`Self::tick`] is due.
    pub fn next_deadline(&self) -> Option<u64> {
        self.traffic.next_deadline()
    }

    /// Ethernet frames that came in.
    pub fn take_packets(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.packets)
    }

    /// Key frames that came in, and whether each was protected.
    pub fn take_keys(&mut self) -> Vec<(Vec<u8>, bool)> {
        core::mem::take(&mut self.keys)
    }

    /// Does something with the data path and keeps what came out of it.
    fn with(&mut self, work: impl FnOnce(&mut Traffic, Out<'_>)) {
        let Self { traffic, packets, keys, lost, .. } = self;
        work(traffic, &mut |got| match got {
            Got::Packet(ethernet) => packets.push(ethernet.to_vec()),
            Got::Key { frame, protected } => keys.push((frame.to_vec(), protected)),
            Got::Dropped(Drop::Duplicate) => lost.repeats += 1,
            Got::Dropped(Drop::Late) => lost.late += 1,
            Got::Dropped(_) => lost.dropped += 1,
            Got::Refused(_) => lost.refused += 1,
        });
    }

    // ---- the network --------------------------------------------------------------------------

    /// The station talks to `partner` on a channel of the 5 GHz band or not; `None` = to nobody.
    pub fn partner(&mut self, station: Addr, partner: Option<&Partner>, five: bool) {
        self.five = five;
        self.ldpc = partner.is_some_and(|partner| partner.common.ldpc);
        let newer = |to: &Partner| to.common.generation() != Generation::Legacy;
        self.newer = partner.is_some_and(newer);
        self.spacing = partner.map_or(0, |partner| partner.common.spacing);
        if partner.is_none() {
            self.gathers = [None; 8];
        }
        self.with(|traffic, out| traffic.partner(station, partner.map(|to| to.addr), out));
    }

    /// The chip has a key; frames count above `packet` only.
    pub fn installed(&mut self, slot: Slot, key: Secret<16>, packet: u64) {
        if slot == Slot::Pair {
            self.pair = Some(key);
        }
        self.with(|traffic, out| traffic.installed(slot, packet, out));
    }

    /// Frames under the pair key that is replaced may still wait in the chip.
    pub fn has_pair_key(&self) -> bool {
        self.pair.is_some()
    }

    pub fn removed(&mut self) {
        self.pair = None;
        self.traffic.removed();
    }

    /// The other side takes frames of `flow` gathered, at most `most`; `None` = no more.
    pub fn gather(&mut self, flow: u8, most: Option<u16>) {
        if let Some(own) = self.gathers.get_mut(usize::from(flow)) {
            *own = most.map(|most| most.clamp(1, 64) as u8);
        }
    }

    /// Frames of `flow` come gathered, from the first number on and at most so many ahead; `None` =
    /// no more.
    pub fn gathered(&mut self, flow: u8, from: Option<(u16, u16)>) {
        self.with(|traffic, out| match from {
            Some((start, size)) => traffic.aggregate(flow, start, size, out),
            None => traffic.stop_aggregate(flow, out),
        });
    }

    /// Gives up what was waited for long enough.
    pub fn tick(&mut self, now: u64) {
        if self.traffic.next_deadline().is_some_and(|due| due <= now) {
            self.with(|traffic, out| traffic.tick(now, out));
        }
    }

    // ---- in -----------------------------------------------------------------------------------

    /// A frame of the air. A management frame comes back, deciphered, the cipher's header still in
    /// its place: it waits for the report about it.
    pub fn frame(&mut self, about: Frame, bytes: &[u8], now: u64) -> Option<Vec<u8>> {
        let bytes = bytes.get(..bytes.len().checked_sub(CHECKSUM)?)?;
        let partner = self.traffic.access_point();
        if let Some((flow, start)) = partner.and_then(|partner| gave_up(bytes, partner)) {
            self.with(|traffic, out| traffic.gave_up(flow, start, now, out));
            return None;
        }
        let header = Header::parse(bytes)?;
        if partner.is_none() && header.kind == Kind::Data {
            // Other people's: without a network there is nothing to lose.
            return None;
        }
        let frame = if header.protected {
            match self.opened(about, bytes, &header) {
                Some(frame) => frame,
                None => {
                    self.lost.closed += 1;
                    return None;
                }
            }
        } else {
            bytes.to_vec()
        };
        match header.kind {
            Kind::Management => return Some(frame),
            Kind::Data => self.with(|traffic, out| traffic.accept(frame, header, now, out)),
            _ => {}
        }
        None
    }

    /// A protected frame in the clear, its check gone. The chip opened it, or it is one of those
    /// it leaves to software.
    fn opened(&self, about: Frame, bytes: &[u8], header: &Header) -> Option<Vec<u8>> {
        let (whole, check) = bytes.split_last_chunk::<CCMP_CHECK>()?;
        let mut frame = whole.to_vec();
        if about.opened {
            return Some(frame);
        }
        let (packet, 0) = read_ccmp_header(whole.get(header.len..)?)? else { return None };
        let key = self.pair.as_ref().filter(|_| header.kind == Kind::Management)?;
        let (head, text) = frame.split_at_mut_checked(header.len + CCMP_HEADER)?;
        ccmp_open(key, &head[..header.len], packet, text, check).then_some(frame)
    }

    // ---- out ----------------------------------------------------------------------------------

    /// A management frame of the station.
    pub fn send_management<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        mut frame: Vec<u8>,
        protected: bool,
    ) -> Result<(), Error> {
        let Some(numbers) = self.traffic.send_management(&mut frame, protected) else {
            self.unsent();
            return Ok(());
        };
        let mut header = MANAGEMENT;
        if let Some(packet) = numbers.packet {
            header += CCMP_HEADER;
            let mut body = frame.split_off(header);
            let seal = |key| ccmp_seal(key, &frame[..MANAGEMENT], packet, &mut body).ok();
            let Some(check) = self.pair.as_ref().and_then(seal) else {
                self.unsent();
                return Ok(());
            };
            frame.extend_from_slice(&body);
            frame.extend_from_slice(&check);
        }
        let about = About {
            class: Class::Management,
            five: self.five,
            tid: 0,
            sequence: numbers.sequence,
            header,
            sealed: None,
            ldpc: false,
        };
        self.send_now(io, &about, &[&frame])
    }

    /// A key frame of the station.
    pub fn send_key<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        frame: &[u8],
        protected: bool,
    ) -> Result<(), Error> {
        let Some(head) = self.traffic.send_key(protected) else {
            self.unsent();
            return Ok(());
        };
        let about = self.about(&head, Class::Careful);
        self.send_now(io, &about, &[head.as_bytes(), &KEY_FRAME.to_be_bytes(), frame])
    }

    /// Sends a frame of the station before anything else happens.
    fn send_now<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        about: &About,
        parts: &[&[u8]],
    ) -> Result<(), Error> {
        if !self.out.room() {
            self.out.sent(io, ROOM_US)?;
        }
        let len = parts.iter().map(|part| part.len()).sum::<usize>();
        if !self.out.room() || len > FRAME_MAX {
            self.unsent();
            return Ok(());
        }
        self.out.send(io, about, parts)
    }

    /// An Ethernet frame of the stack; it goes with the batch. The caller asked for room.
    pub fn send<B: Bus>(&mut self, io: &mut Io<B>, ethernet: &[u8]) -> Result<(), Error> {
        let (Some(head), Some(behind)) = (self.traffic.send(ethernet), ethernet.get(REPLACED..))
        else {
            self.unsent();
            return Ok(());
        };
        let most = self.gathers.get(usize::from(head.tid)).copied().flatten();
        let gathered = most.map(|most| Gathered { most, spacing: self.spacing });
        let about = self.about(&head, Class::Data { gathered: gathered.filter(|_| self.newer) });
        self.out.put(io, &about, &[head.as_bytes(), behind])
    }

    fn about(&self, head: &Head, class: Class) -> About {
        let row = association::Slot::Pair.row();
        About {
            class,
            five: self.five,
            tid: head.tid,
            sequence: head.sequence,
            header: HEADER + if head.packet.is_some() { CCMP_HEADER } else { 0 },
            sealed: head.packet.map(|_| row),
            ldpc: self.ldpc,
        }
    }
}
