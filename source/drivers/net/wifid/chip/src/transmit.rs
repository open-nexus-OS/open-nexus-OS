// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust; the words, the channels and the pages as
// recorded on the SDIO bus of the board)
//
// Derived from drivers/net/wireless/realtek/rtw89/{core.c,txrx.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! Frames on their way out: what the chip is told about each, a place in the data area for it, and
//! the chip's pages it will take. Several go down in one sequence; its last operation asks how many
//! pages are free, so the count is as new as the last sequence without a question of its own.
//!
//! INVARIANTS:
//! - No frame goes down without the pages it takes and a descriptor: the chip has no way to refuse
//!   one, its firmware stops.
//! - A place is written again only after the sequence that sent it ran.

use alloc::collections::VecDeque;

use nexus_driverkit::sdio::seq::{Seq, Val};

use crate::bus::{self, Bus, Io, FREE_PAGES};
use crate::channel::{self, FRAMES_AT, PLACE};
use crate::wire::{self, CHANNEL_MANAGEMENT, CHANNEL_PACKETS};
use crate::Error;

/// Frames that may be under way to the chip.
pub const PLACES: u32 = 32;
/// Bytes the chip is told about a frame, before it.
pub const HEAD: usize = 48;
/// The most bytes of a frame, its headers included.
pub const FRAME_MAX: usize = PLACE - HEAD;
/// The pages the longest frame takes.
const MOST_PAGES: u32 = pages(PLACE + CHECK);
/// Packets that may wait in the chip to be sent: each holds a descriptor, the host has 112 of them
/// ([`crate::buffers`]), and the others stay for its commands.
const DESCRIPTORS: usize = 96;
/// The cipher's check, which the chip adds to a sealed frame and keeps room for.
const CHECK: usize = 8;

/// The free pages of 64 bytes that `bytes` of head, frame and check take: the chip's memory is
/// given out in twos of them (measured 2026-12-29: 63 lengths from 78 to 1,434 bytes, all exact).
/// Whoever counts more believes frames gone that still wait, and hands the chip too many.
const fn pages(bytes: usize) -> u32 {
    2 * bytes.div_ceil(128) as u32
}

/// How a frame is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Management: at the band's lowest rate.
    Management,
    /// Data that everything behind it waits for: at the lowest rate too, never gathered.
    Careful,
    /// Data, at the rate the firmware found best.
    Data {
        /// The other side takes it gathered with others.
        gathered: Option<Gathered>,
    },
}

/// What the other side said about frames in one piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gathered {
    /// The most of them.
    pub most: u8,
    /// The least gap between two, in the standard's code.
    pub spacing: u8,
}

/// What the chip is told about a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct About {
    pub class: Class,
    /// The channel is in the 5 GHz band.
    pub five: bool,
    /// The priority, 0..=7.
    pub tid: u8,
    pub sequence: u16,
    /// Bytes of its header, the cipher's included.
    pub header: usize,
    /// To be enciphered, by the key in this row of the chip's table. The packet number stands in
    /// the cipher's header already.
    pub sealed: Option<u8>,
    /// The other side takes the better error correction.
    pub ldpc: bool,
}

const LOWEST_FIVE: u32 = 4;
const LOWEST_TWO: u32 = 0;
const MANAGEMENT_QUEUE: u32 = 0x12;
/// The chip's name for the cipher.
const CCMP: u32 = 6;

impl About {
    const fn channel(&self) -> u32 {
        match self.class {
            Class::Management => CHANNEL_MANAGEMENT,
            Class::Careful | Class::Data { .. } => CHANNEL_PACKETS,
        }
    }

    /// The chip's queue the frame waits in; within one they leave in their order.
    const fn queue(&self) -> u8 {
        match self.class {
            Class::Management => MANAGEMENT_QUEUE as u8,
            Class::Careful | Class::Data { .. } => {
                let (queue, second) = queue(self.tid);
                queue as u8 | (second as u8) << 2
            }
        }
    }

    /// The pages it takes with `len` bytes.
    const fn pages(&self, len: usize) -> u32 {
        pages(HEAD + len + if self.sealed.is_some() { CHECK } else { 0 })
    }

    /// The words before a frame of `len` bytes.
    fn head(&self, len: usize) -> [u8; HEAD] {
        const WITH_INFO: u32 = 1 << 22;
        const WHOLE_FIRST: u32 = 1 << 10;
        const NOT_GATHERED: u32 = 1 << 13;
        const GATHERED: u32 = 1 << 12;
        const THIS_RATE: u32 = 1 << 30;
        const LDPC: u32 = 1 << 11;
        const ASKS_FIRST: u32 = 1 << 31;
        const CONFIRMED: u32 = 1 << 27;
        const LLC: usize = 8;
        let lowest = if self.five { LOWEST_FIVE } else { LOWEST_TWO };
        let mut words = [0_u32; HEAD / 4];
        let before_payload = (self.header + LLC) as u32 / 2;
        words[0] = WITH_INFO | self.channel() << 16 | before_payload << 11 | WHOLE_FIRST;
        words[2] = len as u32 & 0x3FFF;
        words[3] = u32::from(self.sequence & 0xFFF);
        match self.class {
            Class::Management => {
                words[2] |= MANAGEMENT_QUEUE << 17;
                words[3] |= NOT_GATHERED;
                words[6] = THIS_RATE | lowest << 16;
            }
            Class::Careful | Class::Data { .. } => {
                let (queue, second) = queue(self.tid);
                words[2] |= queue << 17 | u32::from(second) << 23;
                words[7] = lowest << 16;
                words[10] = ASKS_FIRST | CONFIRMED;
            }
        }
        match self.class {
            Class::Management => {}
            Class::Careful => {
                words[3] |= NOT_GATHERED;
                words[6] = THIS_RATE | lowest << 16;
            }
            Class::Data { gathered: None } => words[3] |= NOT_GATHERED,
            Class::Data { gathered: Some(gathered) } => {
                words[3] |= GATHERED;
                words[7] |= u32::from(gathered.most.saturating_sub(1));
                words[8] |= u32::from(gathered.spacing & 7) << 18;
            }
        }
        if self.ldpc && matches!(self.class, Class::Data { .. }) {
            words[6] |= LDPC;
        }
        if let Some(row) = self.sealed {
            words[8] |= CCMP << 9 | 1 << 8 | u32::from(row);
        }
        let mut head = [0; HEAD];
        for (to, word) in head.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *to = word.to_le_bytes();
        }
        head
    }
}

/// The chip's queue for a priority, and whether it is the second one of it.
const fn queue(tid: u8) -> (u32, bool) {
    match tid & 7 {
        1 => (1, false),
        2 => (1, true),
        4 => (2, false),
        5 => (2, true),
        6 => (3, false),
        7 => (3, true),
        3 => (0, true),
        _ => (0, false),
    }
}

/// A sequence that is under way: what is free again once it ran.
#[derive(Debug, Default)]
pub struct Batch {
    places: u32,
    count: u32,
    pages: u32,
    look: Option<Val>,
}

/// See the module.
#[derive(Debug)]
pub struct Outgoing {
    /// A bit per place that is taken.
    taken: u32,
    /// Pages free at the last look, and the most ever seen: nothing was in the chip then.
    pages: u32,
    most: u32,
    /// What the sequences under way take of them, that look did not know of.
    out: u32,
    /// The queue and the pages of each frame the chip may still have, in the order they went down.
    /// It says how many pages are free, not how many frames wait.
    inside: VecDeque<(u8, u32)>,
    filling: Batch,
}

impl Outgoing {
    /// Looks how many pages there are. The chip has sent nothing yet.
    pub fn new<B: Bus>(io: &mut Io<B>) -> Result<Self, Error> {
        let pages = io.rd32(FREE_PAGES)? & 0xFFFF;
        Ok(Self {
            taken: 0,
            pages,
            most: pages,
            out: 0,
            inside: VecDeque::new(),
            filling: Batch::default(),
        })
    }

    /// Whether one more frame may go down, of any length.
    pub fn room(&self) -> bool {
        let free = self.pages.saturating_sub(self.out + self.filling.pages);
        self.taken != u32::MAX && free >= MOST_PAGES && self.inside.len() < DESCRIPTORS
    }

    /// Puts a frame down; it goes with [`Self::close`]. The caller asked for [`Self::room`].
    pub fn put<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        about: &About,
        parts: &[&[u8]],
    ) -> Result<(), Error> {
        let len = parts.iter().map(|part| part.len()).sum::<usize>();
        if !self.room() || len > FRAME_MAX || self.filling.count >= PLACES {
            return Err(Error::NoRoom);
        }
        if self.filling.count == 0 {
            // The sequence is this batch's alone.
            io.flush()?;
        }
        let place = self.taken.trailing_ones();
        let at = FRAMES_AT + place * PLACE as u32;
        channel::lay(io, at, &about.head(len), parts)?;
        io.wr_packet(about.channel(), at, HEAD + len)?;
        self.taken |= 1 << place;
        self.filling.places |= 1 << place;
        self.filling.count += 1;
        let pages = about.pages(len);
        self.filling.pages += pages;
        self.inside.push_back((about.queue(), pages));
        Ok(())
    }

    /// The frames put down since the last time, as one sequence; `None` = none were.
    pub fn close<B: Bus>(&mut self, io: &mut Io<B>) -> Option<(Seq, Batch)> {
        (self.filling.count > 0).then(|| self.finish(io))
    }

    /// Only a look at the pages.
    pub fn look<B: Bus>(&mut self, io: &mut Io<B>) -> Result<(Seq, Batch), Error> {
        io.flush()?;
        Ok(self.finish(io))
    }

    /// Puts one frame down and waits until the chip has it.
    pub fn send<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        about: &About,
        parts: &[&[u8]],
    ) -> Result<(), Error> {
        self.put(io, about, parts)?;
        let (seq, batch) = self.finish(io);
        let ran = io.bus_mut()?.run(seq).map_err(bus::why)?;
        self.ran(&batch, &ran);
        Ok(())
    }

    fn finish<B: Bus>(&mut self, io: &mut Io<B>) -> (Seq, Batch) {
        let mut batch = core::mem::take(&mut self.filling);
        self.out += batch.pages;
        let mut seq = io.take();
        batch.look = Some(seq.rd32(FREE_PAGES));
        (seq, batch)
    }

    /// `seq` ran.
    pub fn ran(&mut self, batch: &Batch, seq: &Seq) {
        self.taken &= !batch.places;
        self.out = self.out.saturating_sub(batch.pages);
        if let Some(look) = batch.look {
            self.seen(seq.value(look) & 0xFFFF);
        }
    }

    /// So many pages are free, of what went down before the last look.
    fn seen(&mut self, free: u32) {
        self.pages = free;
        self.most = self.most.max(free);
        let held = self.most - free + self.out + self.filling.pages;
        let mut counted = self.inside.iter().map(|(_, pages)| pages).sum::<u32>();
        while counted > held {
            counted -= self.first_to_leave().unwrap_or(counted);
        }
    }

    /// Takes the next frame to leave out of the count. Which queue it left the chip does not say:
    /// of the first of each it is the one with the most pages, so never more frames are believed
    /// gone than went.
    fn first_to_leave(&mut self) -> Option<u32> {
        let mut seen = 0_u32;
        let mut most: Option<(usize, u32)> = None;
        for (at, (queue, pages)) in self.inside.iter().enumerate() {
            let first = seen >> queue & 1 == 0;
            seen |= 1 << queue;
            if first && most.is_none_or(|(_, so_far)| *pages > so_far) {
                most = Some((at, *pages));
            }
        }
        self.inside.remove(most?.0).map(|(_, pages)| pages)
    }

    /// Waits at most about `within_us` until the chip sent what it was given; `false` = it did not.
    /// Everything put down ran before.
    pub fn sent<B: Bus>(&mut self, io: &mut Io<B>, within_us: u32) -> Result<bool, Error> {
        match io.wait_pages(self.most, within_us) {
            Ok(()) => {
                self.seen(self.most);
                Ok(true)
            }
            Err(Error::NotReached { value, .. }) => {
                self.seen(value & 0xFFFF);
                Ok(false)
            }
            Err(why) => Err(why),
        }
    }
}

const _: () = assert!(wire::bus_len(PLACE) == PLACE);

#[cfg(test)]
mod tests {
    use super::*;

    fn words(about: &About, len: usize) -> [u32; 12] {
        let head = about.head(len);
        core::array::from_fn(|i| u32::from_le_bytes(head[4 * i..4 * i + 4].try_into().unwrap()))
    }

    const PLAIN: About = About {
        class: Class::Management,
        five: true,
        tid: 0,
        sequence: 0x62B,
        header: 24,
        sealed: None,
        ldpc: false,
    };

    /// The rows recorded on the bus (docs/board/measurements/2026-12-26-wifi-join-on-the-bus).
    #[test]
    fn the_words_are_those_recorded() {
        let management = words(&PLAIN, 0x1E);
        assert_eq!(
            management,
            [0x0048_8400, 0, 0x0024_001E, 0x262B, 0, 0, 0x4004_0000, 0, 0, 0, 0, 0]
        );

        let key = About { class: Class::Careful, header: 26, sequence: 1, ..PLAIN };
        let key = words(&key, 0x9B);
        assert_eq!((key[0], key[2], key[3]), (0x0040_8C00, 0x9B, 0x2001));
        assert_eq!((key[6], key[10]), (0x4004_0000, 0x8800_0000));

        let gathered = Some(Gathered { most: 64, spacing: 0 });
        let data = About {
            class: Class::Data { gathered },
            header: 34,
            sequence: 5,
            sealed: Some(6),
            ldpc: true,
            ..PLAIN
        };
        let data = words(&data, 0x46);
        assert_eq!((data[0], data[2], data[3]), (0x0040_AC00, 0x46, 0x1005));
        assert_eq!((data[7] & 0xFF, data[8], data[10]), (0x3F, 0xD06, 0x8800_0000));
    }
}
