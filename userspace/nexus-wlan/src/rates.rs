// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what two radios can do together: the capability elements of both sides become a rate
//! mask and a width. Choosing a rate for a frame is the chip's work, or its driver's; there is no
//! algorithm here.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/rates.rs

use crate::ie::{find, find_extension, id};
use crate::regulatory::{Band, Channel, Gate, Span, Width};

/// Rates of the oldest kinds in units of 500 kbit/s, in the order of [`Capabilities::legacy`].
pub const LEGACY: [u8; 12] = [2, 4, 11, 22, 12, 18, 24, 36, 48, 72, 96, 108];
/// The first of them that is OFDM.
const FIRST_OFDM: usize = 4;

/// A generation of the standard's modulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Generation {
    Legacy,
    /// 802.11n.
    Ht,
    /// 802.11ac.
    Vht,
    /// 802.11ax.
    He,
}

/// The highest rate index of each number of streams; `None` = that number is not used.
pub type Streams = [Option<u8>; 2];

/// What one side can do, or what both can.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// A bit per rate of [`LEGACY`].
    pub legacy: u16,
    pub ht: Streams,
    pub vht: Streams,
    pub he: Streams,
    /// 40 MHz.
    pub forty: bool,
    /// 80 MHz.
    pub eighty: bool,
    /// The short guard interval at 20, 40 and 80 MHz.
    pub short_guard: [bool; 3],
    /// The better error correction (LDPC).
    pub ldpc: bool,
    /// The least gap it needs between two frames of an aggregate, in the standard's code.
    pub spacing: u8,
}

impl Capabilities {
    /// Reads the capability elements of a beacon, a probe response or an association response.
    #[must_use]
    pub fn read(elements: &[u8]) -> Capabilities {
        let mut own = Capabilities::default();
        for number in [id::RATES, id::MORE_RATES] {
            for &rate in find(elements, number, 1..=255).map_or(&[][..], |element| element.data) {
                if let Some(bit) = LEGACY.iter().position(|&known| known == rate & 0x7f) {
                    own.legacy |= 1 << bit;
                }
            }
        }
        if let Some(element) = find(elements, id::HT_CAPABILITIES, 26..=26) {
            let info = u16::from_le_bytes([element.data[0], element.data[1]]);
            own.forty = info & 1 << 1 != 0;
            own.short_guard[0] = info & 1 << 5 != 0;
            own.short_guard[1] = info & 1 << 6 != 0;
            own.ldpc = info & 1 != 0;
            own.spacing = element.data[2] >> 2 & 7;
            for (streams, mask) in own.ht.iter_mut().zip(&element.data[3..]) {
                *streams = (*mask != 0).then(|| 7 - mask.leading_zeros() as u8);
            }
        }
        if let Some(element) = find(elements, id::VHT_CAPABILITIES, 12..=12) {
            own.eighty = true;
            own.short_guard[2] = element.data[0] & 1 << 5 != 0;
            own.vht = per_stream([element.data[4], element.data[5]], [7, 8, 9]);
        }
        // Six bytes of MAC and eleven of radio capabilities, then the rates up to 80 MHz.
        if let Some(data) = find_extension(elements, id::HE_CAPABILITIES, 21) {
            own.he = per_stream([data[17], data[18]], [7, 9, 11]);
        }
        own
    }

    /// What both sides can do.
    #[must_use]
    pub fn common(&self, other: &Capabilities) -> Capabilities {
        let both = |a: Streams, b: Streams| {
            let mut out = [None; 2];
            for (out, (a, b)) in out.iter_mut().zip(a.iter().zip(&b)) {
                *out = a.zip(*b).map(|(a, b)| a.min(b));
            }
            out
        };
        let mut short_guard = [false; 3];
        for (at, out) in short_guard.iter_mut().enumerate() {
            *out = self.short_guard[at] && other.short_guard[at];
        }
        Capabilities {
            legacy: self.legacy & other.legacy,
            ht: both(self.ht, other.ht),
            vht: both(self.vht, other.vht),
            he: both(self.he, other.he),
            forty: self.forty && other.forty,
            eighty: self.eighty && other.eighty,
            short_guard,
            ldpc: self.ldpc && other.ldpc,
            spacing: self.spacing.max(other.spacing),
        }
    }

    /// The newest generation these capabilities hold.
    #[must_use]
    pub fn generation(&self) -> Generation {
        if self.he[0].is_some() {
            Generation::He
        } else if self.vht[0].is_some() {
            Generation::Vht
        } else if self.ht[0].is_some() {
            Generation::Ht
        } else {
            Generation::Legacy
        }
    }

    /// The oldest rates as an association request lists them on `band`: 5 GHz has no rates below
    /// OFDM. The rates marked basic are those every station of the network must know.
    #[must_use]
    pub fn legacy_rates(&self, band: Band) -> alloc::vec::Vec<u8> {
        let first = if band == Band::Five { FIRST_OFDM } else { 0 };
        let known = LEGACY.iter().enumerate().skip(first);
        known.filter(|(bit, _)| self.legacy >> bit & 1 != 0).map(|(_, &rate)| rate).collect()
    }
}

/// Two bits per number of streams: which of `tops` is the highest rate, 3 = none.
fn per_stream(map: [u8; 2], tops: [u8; 3]) -> Streams {
    let map = u16::from_le_bytes(map);
    let top = |at: u16| tops.get(usize::from(map >> (2 * at) & 3)).copied();
    [top(0), top(1)]
}

/// The channel an access point works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Operation {
    pub primary: Channel,
    /// The middle of its 40 MHz, if it uses them.
    pub forty: Option<u16>,
    /// The middle of its 80 MHz.
    pub eighty: Option<u16>,
}

impl Operation {
    /// Reads the operation elements of a frame heard on `tuned`. `None` when they name another
    /// primary channel.
    #[must_use]
    pub fn read(elements: &[u8], tuned: Channel) -> Option<Operation> {
        let mut own = Operation { primary: tuned, forty: None, eighty: None };
        if let Some(element) = find(elements, id::CHANNEL, 1..=1) {
            if element.data[0] != tuned.number() {
                return None;
            }
        }
        let Some(element) = find(elements, id::HT_OPERATION, 22..=22) else { return Some(own) };
        if element.data[0] != tuned.number() {
            return None;
        }
        own.forty = match element.data[1] & 3 {
            1 => Some(tuned.center() + 10),
            3 => Some(tuned.center() - 10),
            _ => None,
        };
        if find(elements, id::VHT_OPERATION, 5..=5).is_some_and(|element| element.data[0] >= 1) {
            own.eighty = tuned.eighty();
        }
        Some(own)
    }

    /// The widest span both sides can use inside the rules: what the rules refuse at 80 MHz they
    /// may allow at 40.
    #[must_use]
    pub fn span(&self, common: &Capabilities, gate: &Gate) -> Span {
        let wide = [
            self.eighty.filter(|_| common.eighty).map(|middle| (Width::W80, middle)),
            self.forty.filter(|_| common.forty).map(|middle| (Width::W40, middle)),
        ];
        wide.into_iter()
            .flatten()
            .filter_map(|(width, middle)| Span::new(self.primary, width, middle))
            .find(|span| gate.transmit(*span).is_ok())
            .unwrap_or(Span::narrow(self.primary))
    }

    /// The widest span the access point itself uses: its beacon says all of it is free of radar.
    #[must_use]
    pub fn whole(&self) -> Span {
        let wide = [
            self.eighty.map(|middle| (Width::W80, middle)),
            self.forty.map(|middle| (Width::W40, middle)),
        ];
        wide.into_iter()
            .flatten()
            .find_map(|(width, middle)| Span::new(self.primary, width, middle))
            .unwrap_or(Span::narrow(self.primary))
    }
}
