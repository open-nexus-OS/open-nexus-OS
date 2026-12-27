// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, every length checked; only what a
// station needs of a report)
//
// Derived from drivers/net/wireless/realtek/rtw89/{core.c,core.h,txrx.h,phy.c,rtw8852b_common.c} at
// commit ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! What the chip says about a frame: a few words before it, and a report of the receiver behind it
//! (how strong, on which channel). Frame and report carry the same small number; a management
//! frame waits for its report here.
//!
//! INVARIANT: a report is the chip's word: a length in it that does not fit ends its reading, and
//! at most [`WAITING`] frames wait.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::radio::reported;
use crate::wire::{Rx, RxKind};

/// The frames that wait for a report: those of one number come in one piece from the air, and a
/// management frame comes alone.
const WAITING: usize = 8;

/// What the words before a frame say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The number its report carries too.
    pub group: u8,
    /// Management, not data and not control.
    pub management: bool,
    /// It did not arrive whole, or its check failed.
    pub damaged: bool,
    /// The chip deciphered it, and the cipher's check holds. The cipher's header is still in its
    /// place, its check still behind the frame.
    pub opened: bool,
}

impl Frame {
    /// Reads them; `None` = no frame, or the short form that does not say what it is.
    pub fn of(rx: &Rx<'_>) -> Option<Self> {
        if rx.kind != RxKind::Frame {
            return None;
        }
        const CRC_OR_CHECK: u32 = 0b11 << 9;
        const LEFT_AS_IT_WAS: u32 = 1 << 1;
        const DECIPHERED: u32 = 1 << 2;
        let kind = word(rx.head, 4)? & 0b11;
        let state = word(rx.head, 3)?;
        Some(Self {
            group: group(rx)?,
            management: kind == 0,
            damaged: state & CRC_OR_CHECK != 0,
            opened: state & (DECIPHERED | LEFT_AS_IT_WAS | CRC_OR_CHECK) == DECIPHERED,
        })
    }
}

/// How something was received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// The number of its frames.
    pub group: u8,
    /// Decibels over a milliwatt, at the antenna that heard it better.
    pub signal: i8,
    /// The channel, where the receiver says it: not for the oldest rates.
    pub channel: Option<u8>,
}

impl Report {
    /// Reads one; `None` = no report, or one that does not hold.
    pub fn of(rx: &Rx<'_>) -> Option<Self> {
        if rx.kind != RxKind::Reception {
            return None;
        }
        const MAC_PART: u32 = 1 << 23;
        const TO_THIS_STATION: u32 = 1 << 0;
        const OLDEST_RATES: u32 = 4;
        let behind = if word(rx.head, 0)? & MAC_PART != 0 { mac_part(rx.packet)? } else { 0 };
        let report = rx.packet.get(behind..)?;
        let first = word(report, 0)?;
        const VALID: u32 = 1 << 7;
        if first & VALID == 0 || (first >> 8 & 0xFF) as usize * 8 != report.len() {
            return None;
        }
        let average = (first >> 24) as u8;
        let paths = word(report, 1)?.to_le_bytes();
        let rate = word(rx.head, 1)? >> 16 & 0x1FF;
        let mut parts = Parts { rest: report.get(8..)? };
        let (mut channel, mut power) = (None, None);
        // Below this kind the receiver gave the frame up; its parts say nothing.
        const WHOLE: u32 = 11;
        if first & 0x1F >= WHOLE {
            for (kind, part) in &mut parts {
                let first = word(part, 0)?;
                match kind {
                    0 => power = Some((first >> 8) as u8),
                    1 => {
                        channel = reported((first >> 16) as u8);
                        let ours = word(rx.head, 3)? & TO_THIS_STATION != 0;
                        if ours && rate >= OLDEST_RATES {
                            power = Some((first >> 8) as u8);
                        }
                    }
                    _ => {}
                }
            }
        }
        // The power that arrived, where the report has it, instead of what the amplifiers made of
        // it: the difference goes to both antennas.
        let better = i16::from(paths[0].max(paths[1]));
        let raw = power.map_or(better, |power| better + i16::from(power) - i16::from(average));
        let signal = (raw.clamp(0, 255) >> 1) - 110;
        Some(Self { group: group(rx)?, signal: signal as i8, channel })
    }
}

/// The parts of a report, by their kind. One that does not fit ends it.
struct Parts<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Parts<'a> {
    type Item = (u32, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        /// Bytes of each kind; 0 = the part says it itself.
        const LENGTHS: [u8; 32] = [
            16, 32, 24, 24, 8, 8, 8, 8, 0, 8, 0, 176, 0, 0, 0, 0, 0, 0, 16, 24, 0, 0, 0, 0, 24, 24,
            24, 24, 32, 32, 32, 32,
        ];
        let first = word(self.rest, 0)?;
        let kind = first & 0x1F;
        let len = match usize::from(LENGTHS[kind as usize]) {
            0 => (first >> 5 & 0x7F) as usize * 8,
            len => len,
        };
        let (part, rest) = self.rest.split_at_checked(len).filter(|(part, _)| !part.is_empty())?;
        self.rest = rest;
        Some((kind, part))
    }
}

/// Bytes the MAC puts before the receiver's report: its counts and each user's word.
fn mac_part(report: &[u8]) -> Option<usize> {
    const COUNTS: u32 = 1 << 29;
    let first = word(report, 0)?;
    let users = (first & 0xF) as usize;
    let header = (word(report, 1)? >> 16 & 0xFF) as usize * 8;
    let counts = if first & COUNTS != 0 { 96 } else { 0 };
    (users <= 4).then_some(8 + users.next_multiple_of(2) * 4 + counts + header)
}

fn group(rx: &Rx<'_>) -> Option<u8> {
    Some((word(rx.head, 1)? >> 4 & 0b111) as u8)
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(4 * at..)?.first_chunk::<4>()?;
    Some(u32::from_le_bytes(*bytes))
}

/// Management frames until their report comes.
#[derive(Debug, Default)]
pub struct Waiting {
    frames: VecDeque<(u8, Vec<u8>)>,
    /// Frames that went without one.
    pub unreported: u64,
}

impl Waiting {
    /// Keeps a frame. One of another number is not reported any more.
    pub fn push(&mut self, group: u8, frame: &[u8]) {
        if self.frames.front().is_some_and(|(first, _)| *first != group) {
            self.unreported += self.frames.len() as u64;
            self.frames.clear();
        }
        if self.frames.len() == WAITING {
            self.frames.pop_front();
            self.unreported += 1;
        }
        self.frames.push_back((group, frame.to_vec()));
    }

    /// The frames `report` is about.
    pub fn take(&mut self, report: &Report) -> impl Iterator<Item = Vec<u8>> + '_ {
        let ours = self.frames.front().is_some_and(|(group, _)| *group == report.group);
        let count = if ours { self.frames.len() } else { 0 };
        self.frames.drain(..count).map(|(_, frame)| frame)
    }
}
