// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the tables read where they lie, a second
// limit beside the chip's own)
//
// Derived from drivers/net/wireless/realtek/rtw89/{phy.c,phy.h,core.h,regd.c,rtw8852b_common.c,
// rtw8852b_table.c} at commit ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its
// BSD-3-Clause option (ADR-0116).

//! How strong the radio may send: the power of each rate, and the limits. Two of them hold at once,
//! the chip's table for the country (what its maker measured to stay within the rules, band edges
//! included) and what the driver was told; the lower one goes to the chip.
//!
//! INVARIANT: a country the table does not know gets the world's limits, the lowest of all.

use super::access::ALL;
use super::channel::{Tuned, Width};
use super::regs::*;
use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::Error;

static RATES: &[u8] = include_bytes!("../../tables/rate_power.bin");
static LIMITS: [&[u8]; 2] =
    [include_bytes!("../../tables/limit_2g.bin"), include_bytes!("../../tables/limit_5g.bin")];
static UNIT_LIMITS: [&[u8]; 2] = [
    include_bytes!("../../tables/limit_ru_2g.bin"),
    include_bytes!("../../tables/limit_ru_5g.bin"),
];
static SHAPE: &[u8] = include_bytes!("../../tables/shape.bin");
static DOMAINS: &[u8] = include_bytes!("../../tables/domains.bin");

/// How many domains the tables have; the first one is the world.
const DOMAIN_COUNT: usize = 19;
const CHANNELS: [usize; 2] = [14, 53];

/// The kinds of rates, as the tables count them.
const OLDEST: usize = 0;
const OLD: usize = 1;
const NEW: usize = 2;
const KINDS: usize = 3;

/// What the driver may send with on a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allowance {
    /// The country's two letters; anything else is the world.
    pub country: [u8; 2],
    /// The highest power in halves of a dBm.
    pub highest: i8,
}

/// The country's domain at 2.4 and at 5 GHz.
fn domains(country: [u8; 2]) -> [usize; 2] {
    let (rows, _) = DOMAINS.as_chunks::<4>();
    match rows.binary_search_by_key(&country, |row| [row[0], row[1]]) {
        Ok(at) => [rows[at][2].into(), rows[at][3].into()],
        Err(_) => [0; 2],
    }
}

/// Where a channel stands in the tables of its band.
fn place_of(channel: u8) -> usize {
    usize::from(match channel {
        ..=14 => channel.saturating_sub(1),
        15..=64 => channel.saturating_sub(36) / 2,
        65..=144 => channel.saturating_sub(100) / 2 + 15,
        _ => channel.saturating_sub(149) / 2 + 38,
    })
}

/// The limits of one channel.
struct Limits {
    band: usize,
    domain: usize,
    highest: i8,
}

impl Limits {
    fn new(tuned: Tuned, allowed: Allowance) -> Self {
        let band = usize::from(!tuned.is_two_four());
        Self { band, domain: domains(allowed.country)[band], highest: allowed.highest }
    }

    /// A value of a table that has it for every domain and channel; the world's where the domain
    /// has none. The tables count quarters of a dBm, the chip halves.
    fn at(&self, table: &[u8], before: usize, channel: u8) -> i8 {
        let channels = CHANNELS[self.band];
        let read = |domain: usize| {
            let at = (before * DOMAIN_COUNT + domain) * channels + place_of(channel);
            table.get(at).map_or(0, |byte| *byte as i8)
        };
        let own = read(self.domain);
        let value = if own != 0 { own } else { read(0) };
        (value >> 1).min(self.highest)
    }

    /// Without and with the beam formed to a station.
    fn pair(&self, width: Width, streams: usize, kind: usize, channel: u8) -> [i8; 2] {
        [0, 1].map(|beam| {
            let before = ((width as usize * 2 + streams) * KINDS + kind) * 2 + beam;
            self.at(LIMITS[self.band], before, channel)
        })
    }

    /// For a part of a channel's tones: `unit` counts them, 26, 52, 106.
    fn of_unit(&self, unit: usize, streams: usize, channel: u8) -> i8 {
        self.at(UNIT_LIMITS[self.band], unit * 2 + streams, channel)
    }

    /// The registers' values for one number of streams.
    fn page(&self, tuned: Tuned, streams: usize) -> [i8; PAGE] {
        let mut page = [0; PAGE];
        let mut put = |at: usize, value: [i8; 2]| page[at..at + 2].copy_from_slice(&value);
        let (center, primary) = (tuned.center(), tuned.primary());
        let new = |width, channel| self.pair(width, streams, NEW, channel);
        let lowest = center - (span(tuned.width()) - 1) * 2;
        if tuned.width() != Width::Mhz80 {
            put(0, self.pair(Width::Mhz20, streams, OLDEST, lowest));
            put(2, self.pair(Width::Mhz40, streams, OLDEST, center));
        }
        put(4, self.pair(Width::Mhz20, streams, OLD, primary));
        for i in 0..span(tuned.width()) {
            put(6 + 2 * usize::from(i), new(Width::Mhz20, lowest + 4 * i));
        }
        match tuned.width() {
            Width::Mhz20 => {}
            Width::Mhz40 => put(22, new(Width::Mhz40, center)),
            Width::Mhz80 => {
                let halves = [center - 4, center + 4].map(|half| new(Width::Mhz40, half));
                put(22, halves[0]);
                put(24, halves[1]);
                put(30, new(Width::Mhz80, center));
                // The 40 MHz between the halves: the lower of their limits.
                put(36, [0, 1].map(|beam| halves[0][beam].min(halves[1][beam])));
            }
        }
        page
    }

    fn unit_page(&self, tuned: Tuned, streams: usize) -> [i8; UNIT_PAGE] {
        let lowest = tuned.center() - (span(tuned.width()) - 1) * 2;
        let mut page = [0; UNIT_PAGE];
        for (unit, row) in page.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            for (value, i) in row.iter_mut().zip(0..span(tuned.width())) {
                *value = self.of_unit(unit, streams, lowest + 4 * i);
            }
        }
        page
    }
}

/// Bytes of the limits of one number of streams, and of those of parts of a channel.
const PAGE: usize = 40;
const UNIT_PAGE: usize = 24;

/// How many times 20 MHz.
const fn span(width: Width) -> u8 {
    match width {
        Width::Mhz20 => 1,
        Width::Mhz40 => 2,
        Width::Mhz80 => 4,
    }
}

/// The power of each rate: the oldest four, the old eight, then for one and for two streams the
/// twelve new ones and four of a robust kind.
const RATE_COUNT: usize = 44;

/// Reads the rates' powers of a band, and the five offsets behind them.
fn rates(band: usize) -> ([i8; RATE_COUNT], [i8; 5]) {
    const FIRST: [[usize; 5]; 2] = [[0, 4, 12, 24, 0], [0, 4, 28, 40, 0]];
    let (mut rates, mut offsets) = ([0; RATE_COUNT], [0; 5]);
    for row in RATES.as_chunks::<12>().0 {
        let [of_band, streams, kind, shift, count] = [0, 1, 2, 3, 4].map(|i| usize::from(row[i]));
        // The oldest rates are listed at 2.4 GHz alone and count for both.
        if of_band != band && !(kind == OLDEST && of_band == 0) {
            continue;
        }
        let to: &mut [i8] = if kind == 4 { &mut offsets } else { &mut rates };
        let first = FIRST[streams & 1].get(kind).map_or(RATE_COUNT, |first| first + shift);
        for (to, value) in to.iter_mut().skip(first).zip(&row[8..8 + count.min(4)]) {
            *to = (*value as i8) >> 1;
        }
    }
    (rates, offsets)
}

fn write<H: Bus>(io: &mut Io<H>, first: u32, values: &[i8]) -> Result<(), Error> {
    let (words, _) = values.as_chunks::<4>();
    for (reg, word) in (first..).step_by(4).zip(words) {
        io.wr32(reg, u32::from_le_bytes(word.map(|value| value as u8)))?;
    }
    Ok(())
}

/// Sets the power and its limits for a channel.
pub(super) fn set<H: Bus>(io: &mut Io<H>, tuned: Tuned, allowed: Allowance) -> Result<(), Error> {
    let limits = Limits::new(tuned, allowed);
    let (rates, offsets) = rates(limits.band);
    write(io, PWR_BY_RATE, &rates)?;
    let word = offsets.iter().rev().fold(0, |word, value| word << 4 | *value as u32 & 0xF);
    io.mask32(PWR_RATE_OFST_CTRL, 0xF_FFFF, word)?;
    shape(io, tuned, &limits)?;
    for streams in [0, 1] {
        write(io, PWR_LMT + (streams * PAGE) as u32, &limits.page(tuned, streams))?;
    }
    for streams in [0, 1] {
        let first = PWR_RU_LMT + (streams * UNIT_PAGE) as u32;
        write(io, first, &limits.unit_page(tuned, streams))?;
    }
    super::baseband::power_zero(io)
}

/// The filter the oldest rates are sent through: a flat one, one with sharper edges, the one of
/// channel 14.
const FILTERS: [[u32; 8]; 3] = [
    [
        0x023D23FF, 0x0029B354, 0x000FC1C8, 0x00FDB053, 0x00F86F9A, 0x06FAEF92, 0x00FE5FCC,
        0x00FFDFF5,
    ],
    [
        0x023D83FF, 0x002C636A, 0x0013F204, 0x00008090, 0x00F87FB0, 0x06F99F83, 0x00FDBFBA,
        0x00003FF5,
    ],
    [
        0x023B13FF, 0x001C42DE, 0x00FDB0AD, 0x00F60F6E, 0x00FD8F92, 0x0602D011, 0x0001C02C,
        0x00FFF00A,
    ],
];

/// The edges of what is sent, as the domain wants them.
fn shape<H: Bus>(io: &mut Io<H>, tuned: Tuned, limits: &Limits) -> Result<(), Error> {
    let of = |kind: usize| {
        let at = (limits.band * 2 + kind) * DOMAIN_COUNT + limits.domain;
        SHAPE.get(at).copied().unwrap_or(0)
    };
    if tuned.is_two_four() {
        let filter = match (tuned.center(), of(OLDEST)) {
            (14, _) => 2,
            (_, 0) => 0,
            _ => 1,
        };
        for (reg, word) in (R_TXFIR0..).step_by(4).zip(FILTERS[filter]) {
            io.bb_put(reg, ALL, word)?;
        }
    }
    io.bb_put(R_DCFO_OPT, B_TXSHAPE_TRIANGULAR_CFG, of(OLD).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(channel: u8, country: &[u8; 2], highest: i8) -> Limits {
        let Some(tuned) = Tuned::new(channel, channel, Width::Mhz20) else { panic!() };
        Limits::new(tuned, Allowance { country: *country, highest })
    }

    #[test]
    fn a_country_the_table_does_not_know_is_the_world() {
        assert_eq!(domains(*b"00"), [0; 2]);
        assert_eq!(domains([0xFF; 2]), [0; 2]);
        assert_eq!(domains(*b"DE"), [1; 2]);
        assert_eq!(domains(*b"US"), [2; 2]);
        let (rows, rest) = DOMAINS.as_chunks::<4>();
        assert!(rest.is_empty() && rows.is_sorted_by_key(|row| [row[0], row[1]]));
        assert!(rows.iter().all(|row| usize::from(row[2].max(row[3])) < DOMAIN_COUNT));
    }

    #[test]
    fn the_lower_of_both_limits_holds() {
        let own = limits(6, b"DE", i8::MAX).pair(Width::Mhz20, 0, OLD, 6)[0];
        assert!(own > 0);
        assert_eq!(limits(6, b"DE", own - 1).pair(Width::Mhz20, 0, OLD, 6)[0], own - 1);
        assert_eq!(limits(6, b"DE", own + 1).pair(Width::Mhz20, 0, OLD, 6)[0], own);
        // The world's is never above a country's.
        for channel in [1, 6, 11, 36, 52, 100] {
            let of =
                |country| limits(channel, country, i8::MAX).pair(Width::Mhz20, 0, OLD, channel);
            assert!(of(b"00")[0] <= of(b"DE")[0].max(of(b"US")[0]));
        }
    }

    #[test]
    fn every_channel_has_its_place() {
        let places: alloc::vec::Vec<_> =
            (36..=64).chain(100..=144).chain(149..=177).step_by(1).map(place_of).collect();
        assert_eq!(places.first(), Some(&0));
        assert_eq!(places.iter().max(), Some(&52));
        assert_eq!((place_of(1), place_of(14)), (0, 13));
    }
}
