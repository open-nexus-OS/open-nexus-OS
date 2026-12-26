// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, only the channels and widths this chip has)
//
// Derived from drivers/net/wireless/realtek/rtw89/{chan.c,phy.c,core.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! A channel as the radio is set to it: the middle of what it hears and the 20 MHz the beacons are
//! on. Whether a country allows it is not this crate's question.

/// How much of the band is heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Width {
    Mhz20,
    Mhz40,
    Mhz80,
}

/// The parts of the bands the radio has values of its own for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// 2.4 GHz.
    TwoFour,
    /// 5 GHz: channels 36 to 64, 100 to 144, 149 to 177.
    Low,
    Middle,
    High,
}

/// See the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuned {
    center: u8,
    primary: u8,
    width: Width,
}

impl Tuned {
    /// `None` = the primary 20 MHz do not lie in a span of this width around `center`, or this
    /// radio has no such channel.
    pub const fn new(center: u8, primary: u8, width: Width) -> Option<Self> {
        let aside = center.abs_diff(primary);
        let inside = match width {
            Width::Mhz20 => aside == 0,
            Width::Mhz40 => aside == 2,
            Width::Mhz80 => center > 14 && (aside == 2 || aside == 6),
        };
        let known = matches!(center, 1..=14 | 36..=64 | 100..=144 | 149..=177)
            && matches!(primary, 1..=14 | 36..=64 | 100..=144 | 149..=177)
            && (center <= 14) == (primary <= 14);
        if inside && known {
            Some(Self { center, primary, width })
        } else {
            None
        }
    }

    /// The middle of the span, as a channel number.
    pub const fn center(self) -> u8 {
        self.center
    }

    /// The channel the beacons are on.
    pub const fn primary(self) -> u8 {
        self.primary
    }

    /// See [`Width`].
    pub const fn width(self) -> Width {
        self.width
    }

    /// In the 2.4 GHz band.
    pub const fn is_two_four(self) -> bool {
        self.center <= 14
    }

    pub(crate) const fn part(self) -> Part {
        match self.center {
            0..=14 => Part::TwoFour,
            15..=64 => Part::Low,
            65..=144 => Part::Middle,
            _ => Part::High,
        }
    }

    /// Where the primary 20 MHz lie, as the chip counts: 0 alone, then outwards from the middle,
    /// odd above it and even below.
    pub(crate) const fn place(self) -> u32 {
        if matches!(self.width, Width::Mhz20) {
            return 0;
        }
        let steps = (self.center.abs_diff(self.primary) as u32 - 2) / 4;
        2 * steps + if self.primary > self.center { 1 } else { 2 }
    }

    /// The number the receiver reports the primary channel by.
    pub(crate) const fn report_index(self) -> u32 {
        const FIRST: [(u32, u8); 4] = [(5, 149), (4, 132), (3, 100), (2, 36)];
        if self.primary <= 14 {
            return self.primary as u32;
        }
        let mut i = 0;
        while i < FIRST.len() {
            let (group, first) = FIRST[i];
            if self.primary >= first {
                return group << 4 | (self.primary - first) as u32 >> 1;
            }
            i += 1;
        }
        0
    }
}

/// The channel behind the receiver's number for it; `None` = none of ours.
pub(crate) const fn reported(index: u8) -> Option<u8> {
    let step = index & 0xF;
    let channel = match index >> 4 {
        0 => step,
        2 => 36 + 2 * step,
        3 => 100 + 2 * step,
        4 => 132 + 2 * step,
        5 => 149 + 2 * step,
        _ => return None,
    };
    match channel {
        1..=14 | 36..=64 | 100..=144 | 149..=177 => Some(channel),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_channel_comes_back_from_its_number() {
        for channel in (1..=14).chain(36..=64).chain(100..=144).chain(149..=177) {
            let Some(tuned) = Tuned::new(channel, channel, Width::Mhz20) else { panic!() };
            if channel <= 14
                || (channel - 36) % 2 == 0 && channel < 149
                || channel % 2 == 1 && channel >= 149
            {
                assert_eq!(reported(tuned.report_index() as u8), Some(channel));
            }
        }
        assert_eq!(reported(0), None);
        assert_eq!(reported(0xF1), None);
    }

    #[test]
    fn the_primary_channel_is_counted_from_the_middle() {
        let at = |primary, width| Tuned::new(42, primary, width).map(Tuned::place);
        assert_eq!(at(44, Width::Mhz80), Some(1));
        assert_eq!(at(40, Width::Mhz80), Some(2));
        assert_eq!(at(48, Width::Mhz80), Some(3));
        assert_eq!(at(36, Width::Mhz80), Some(4));
        assert_eq!(at(38, Width::Mhz80), None);
        assert_eq!(at(52, Width::Mhz80), None);
        assert_eq!(Tuned::new(38, 36, Width::Mhz40).map(Tuned::place), Some(2));
        assert_eq!(Tuned::new(0, 0, Width::Mhz20), None);
        assert_eq!(Tuned::new(14, 36, Width::Mhz20), None);
    }
}
