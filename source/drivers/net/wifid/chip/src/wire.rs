// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the SDIO addresses and lengths recorded
// on the board, every length checked)
//
// Derived from drivers/net/wireless/realtek/rtw89/{txrx.h,core.h,fw.h,mac.h,phy.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! What the bus carries. OUT: a descriptor of 24 bytes and the packet, to an address that names the
//! channel and the length. IN: packets one after the other, each at a multiple of 8, a descriptor
//! of 16 or 32 bytes before it. A command and an event begin with 8 bytes of their own.
//! Everything that comes in is the chip's word: a length that does not fit ends the read.

/// The block of the function, as set at its enumeration.
pub const BLOCK: usize = 512;
/// The descriptor before a packet that goes out.
pub const TX_HEAD: usize = 24;
/// The head of a command and of an event.
pub const CHANNEL_HEAD: usize = 8;
/// Commands and the firmware.
pub const CHANNEL_COMMAND: u32 = 12;
/// Management frames.
pub const CHANNEL_MANAGEMENT: u32 = 8;
/// Data, of every priority.
pub const CHANNEL_PACKETS: u32 = 0;

const TX_WINDOW: u32 = 0x1_0000;

/// Bytes of a transfer on the bus for `len` bytes of packet: whole words of 8 up to a block, whole
/// blocks above it.
pub const fn bus_len(len: usize) -> usize {
    len.next_multiple_of(if len <= BLOCK { 8 } else { BLOCK })
}

/// Bytes of the transfer that takes `len` waiting bytes: as they are up to a block (whole words of
/// the bus), whole blocks above it.
pub const fn read_len(len: usize) -> usize {
    len.next_multiple_of(if len <= BLOCK { 4 } else { BLOCK })
}

/// Where `len` bytes for `channel` are written: the chip takes their length from the address.
pub const fn tx_addr(channel: u32, len: usize) -> u32 {
    TX_WINDOW | channel << 12 | len.div_ceil(8) as u32
}

/// The same for more than a block, once the chip was told ([`crate::channel::open`]): what lies
/// between the packet's end and the block's, in units of 2 bytes. `odd` changes with every such
/// write; the packet's end is a multiple of 8, so its bit is free.
pub const fn tx_addr_filled(channel: u32, len: usize, odd: bool) -> u32 {
    let filled = bus_len(len) - len.next_multiple_of(8);
    TX_WINDOW | channel << 12 | (filled as u32 / 2) | odd as u32
}

/// What goes out on the command channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tx {
    word0: u32,
}

impl Tx {
    /// A command.
    pub const fn command() -> Self {
        Self { word0: CHANNEL_COMMAND << 16 }
    }

    /// A piece of the firmware: no command head behind the descriptor.
    pub const fn firmware() -> Self {
        Self { word0: CHANNEL_COMMAND << 16 | 1 << 20 }
    }

    /// The descriptor for a packet of `len` bytes.
    pub fn head(self, len: usize) -> [u8; TX_HEAD] {
        let mut head = [0; TX_HEAD];
        head[0..4].copy_from_slice(&self.word0.to_le_bytes());
        head[8..12].copy_from_slice(&(len as u32 & 0x3FFF).to_le_bytes());
        head
    }
}

/// A command of the firmware, by its three numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub category: u8,
    pub class: u8,
    pub function: u8,
}

/// What the firmware is asked to answer to a command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Acks(u32);

impl Acks {
    pub const NONE: Self = Self(0);
    /// That it arrived ([`EventKind::Received`]).
    pub const RECEIVED: Self = Self(1 << 14);
    /// That it was carried out, and how it went ([`EventKind::Done`]).
    pub const DONE: Self = Self(1 << 15);
}

impl Command {
    /// The header of an image that follows.
    pub const FIRMWARE_HEADER: Self = Self { category: 1, class: 3, function: 0 };
    /// A role of this station's: made, changed, removed.
    pub const ROLE: Self = Self { category: 1, class: 8, function: 4 };

    /// The command's head for `len` bytes behind it.
    pub fn head(self, sequence: u8, len: usize, acks: Acks) -> [u8; CHANNEL_HEAD] {
        let id = u32::from(self.category & 3)
            | u32::from(self.class & 0x3F) << 2
            | u32::from(self.function) << 8
            | u32::from(sequence) << 24;
        let total = (len + CHANNEL_HEAD) as u32 & 0x3FFF | acks.0;
        let mut head = [0; CHANNEL_HEAD];
        head[0..4].copy_from_slice(&id.to_le_bytes());
        head[4..8].copy_from_slice(&total.to_le_bytes());
        head
    }
}

/// Why something that came in is not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// It ends before its own length does.
    Truncated,
    /// Its length says more than there is, or nothing.
    Length,
    /// An event this driver does not know, by its three numbers.
    Unknown { category: u8, class: u8, function: u8 },
}

/// The events this driver knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// A command arrived.
    Received,
    /// A command was carried out.
    Done,
    /// A line of the firmware's log.
    Log,
    /// An answer about a packet the firmware keeps.
    PacketKept,
    /// A step of a scan the firmware runs.
    Scan,
    /// The beacons are missed, or the signal crossed its bound.
    BeaconFilter,
    /// What a frame of the driver's became.
    TransmitReport,
    /// The rate the firmware chose for a station.
    Rate,
    /// The lowest rate is tried again.
    LowRateRetry,
}

/// An event of the firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    pub kind: EventKind,
    pub body: &'a [u8],
}

impl<'a> Event<'a> {
    /// Reads one from the packet that carries it.
    pub fn parse(packet: &'a [u8]) -> Result<Self, Bad> {
        let (head, _) = packet.split_first_chunk::<CHANNEL_HEAD>().ok_or(Bad::Truncated)?;
        let len = usize::from(u16::from_le_bytes([head[4], head[5]]) & 0x3FFF);
        let body = packet.get(CHANNEL_HEAD..len).ok_or(Bad::Length)?;
        let (category, class, function) = (head[0] & 3, head[0] >> 2, head[1]);
        let kind = match (category, class, function) {
            (1, 0x0, 0x0) => EventKind::Received,
            (1, 0x0, 0x1) => EventKind::Done,
            (1, 0x0, 0x2) => EventKind::Log,
            (1, 0x1, 0x2) => EventKind::PacketKept,
            (1, 0x1, 0x9) => EventKind::Scan,
            (1, 0x1, 0xD) => EventKind::BeaconFilter,
            (1, 0x9, 0x1) => EventKind::TransmitReport,
            (2, 0x1, 0x0) => EventKind::Rate,
            (2, 0x2, 0x3) => EventKind::LowRateRetry,
            _ => return Err(Bad::Unknown { category, class, function }),
        };
        Ok(Self { kind, body })
    }
}

/// What the firmware says about a command it was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub command: Command,
    /// The command's number.
    pub sequence: u8,
    /// How it went, 0 = well; `None` = it only arrived.
    pub result: Option<u8>,
}

impl Answer {
    /// Reads one from an event; `None` = the event is another one, or too short.
    pub fn of(event: &Event<'_>) -> Option<Self> {
        let [id, function, c, d] = *event.body.first_chunk::<4>()?;
        let command = Command { category: id & 3, class: id >> 2, function };
        let (sequence, result) = match event.kind {
            EventKind::Received => (c, None),
            EventKind::Done => (d, Some(c)),
            _ => return None,
        };
        Some(Self { command, sequence, result })
    }
}

/// What a packet that came in is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RxKind {
    /// A frame from the air.
    Frame,
    /// How a frame was received.
    Reception,
    /// An event of the firmware.
    Event,
    /// Another report, by its number.
    Other(u8),
}

/// A packet out of a read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rx<'a> {
    pub kind: RxKind,
    /// Its descriptor: 16 or 32 bytes.
    pub head: &'a [u8],
    /// The receiver's own words about a frame, between the descriptor and the packet.
    pub info: &'a [u8],
    pub packet: &'a [u8],
}

/// The packets of one read. A packet that does not fit ends it: where the next one would begin is
/// not known any more. In a read that took less than what waited it is one the end cut
/// ([`Received::cut`]).
pub fn received(read: &[u8]) -> Received<'_> {
    Received { rest: read, cut: &[] }
}

/// See [`received`].
pub struct Received<'a> {
    rest: &'a [u8],
    cut: &'a [u8],
}

impl<'a> Received<'a> {
    /// The bytes from the packet on that did not fit.
    pub fn cut(&self) -> &'a [u8] {
        self.cut
    }
}

impl<'a> Iterator for Received<'a> {
    type Item = Result<Rx<'a>, Bad>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let read = core::mem::take(&mut self.rest);
        let Some(raw) = read.first_chunk::<4>() else {
            self.cut = read;
            return Some(Err(Bad::Truncated));
        };
        let first = u32::from_le_bytes(*raw);
        let len = (first & 0x3FFF) as usize;
        if len == 0 {
            // The read is as long as whole blocks; behind the last packet lies nothing.
            return None;
        }
        let head = if first >> 31 != 0 { 32 } else { 16 };
        let info = (first >> 28 & 7) as usize * 8 + (first >> 14 & 3) as usize * 2;
        let end = head + info + len;
        let (Some(head_bytes), Some(info_bytes), Some(packet)) =
            (read.get(..head), read.get(head..head + info), read.get(head + info..end))
        else {
            self.cut = read;
            return Some(Err(Bad::Length));
        };
        self.rest = read.get(end.next_multiple_of(8)..).unwrap_or_default();
        let kind = match first >> 24 & 0xF {
            0 => RxKind::Frame,
            1 => RxKind::Reception,
            10 => RxKind::Event,
            other => RxKind::Other(other as u8),
        };
        Some(Ok(Rx { kind, head: head_bytes, info: info_bytes, packet }))
    }
}
