// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, reads gathered, only the fields the
// radio needs, every place inside the map)
//
// Derived from drivers/net/wireless/realtek/rtw89/{efuse.c,rtw8852b_common.c,rtw8852b_common.h} at
// commit ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! What the factory wrote into this chip: the board's front end, its country, the crystal, and what
//! was measured on this very chip. It is the chip's own identity: none of it is ever printed, and
//! the type has no text form.

use alloc::vec;
use alloc::vec::Vec;

use super::access::{field, signed, Path};
use super::channel::Part;
use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::Error;

/// The store: bytes that hold blocks, the first bytes of it that hold none, the trims behind it.
const STORE: u32 = 1216;
const LOCKED: usize = 4;
const TRIMS: u32 = 0x580;
const TRIM_BYTES: u32 = 128;
/// The map the blocks fill.
const MAP: usize = 2048;
/// What an unwritten byte reads.
const EMPTY: u8 = 0xFF;
const READ_WITHIN: (u16, u16) = (1000, 10);

/// Places in the map.
mod at {
    pub const POWER: [usize; 2] = [0x210, 0x23A];
    pub const CRYSTAL: usize = 0x2B9;
    pub const FRONT_END: usize = 0x2CA;
    pub const COUNTRY: usize = 0x2CB;
    pub const THERMAL: [usize; 2] = [0x2D0, 0x2D1];
    /// 2.4 GHz oldest rates, 2.4 GHz, 5 GHz low, middle, high.
    pub const GAIN: [usize; 5] = [0x2D6, 0x2D4, 0x2D8, 0x2DA, 0x2DC];
}

/// Places among the trims, as the chip numbers them.
mod trim {
    /// The highest place; the groups go down from it.
    pub const POWER: [usize; 2] = [0x5D6, 0x5AB];
    pub const THERMAL: [usize; 2] = [0x5DF, 0x5DC];
    pub const BIAS: [usize; 2] = [0x5DE, 0x5DB];
    /// 2.4 GHz, 5 GHz low, middle, high.
    pub const GAIN: [[usize; 4]; 2] = [[0x5BB, 0x5BA, 0x5B9, 0x5B8], [0x590, 0x58F, 0x58E, 0x58D]];
}

/// Groups of channels a power was measured for: the oldest rates, all others at 2.4 and at 5 GHz.
pub(crate) const CCK_GROUPS: usize = 6;
pub(crate) const LOW_GROUPS: usize = 5;
pub(crate) const GROUPS: usize = LOW_GROUPS + 14;
pub(crate) const TRIM_GROUPS: usize = 8;

/// See the module.
pub struct Factory {
    pub(crate) front_end: u8,
    /// Two letters; other bytes when none was written.
    pub(crate) country: [u8; 2],
    pub(crate) crystal: u8,
    /// The transmit power's offsets by path and group.
    pub(crate) power_cck: [[i8; CCK_GROUPS]; 2],
    pub(crate) power: [[i8; GROUPS]; 2],
    pub(crate) power_trim: [[i8; TRIM_GROUPS]; 2],
    /// The thermometer when all this was measured.
    pub(crate) thermal: [u8; 2],
    pub(crate) thermal_trim: Option<[u8; 2]>,
    pub(crate) bias_trim: Option<[u8; 2]>,
    /// The receiver's gain by path: the oldest rates first, then [`Part`] by [`Part`].
    pub(crate) gain: Option<[[i8; 5]; 2]>,
    pub(crate) gain_trim: Option<[[i8; 4]; 2]>,
}

/// A byte with a value for each path: the first path's in its high half.
fn halves(byte: u8) -> [i8; 2] {
    [signed(u32::from(byte) >> 4, 4) as i8, signed(byte.into(), 4) as i8]
}

/// All of `bytes`, unless none of them was ever written.
fn written<const N: usize>(bytes: [u8; N]) -> Option<[u8; N]> {
    bytes.iter().any(|byte| *byte != EMPTY).then_some(bytes)
}

impl Factory {
    /// Reads it out of the map and the trims.
    pub(crate) fn parse(map: &[u8; MAP], trims: &[u8; TRIM_BYTES as usize]) -> Self {
        let trimmed = |place: usize| trims[place - TRIMS as usize];
        let both = |places: [usize; 2]| places.map(trimmed);
        let gain = written(at::GAIN.map(|place| map[place])).map(|bytes| {
            let values = bytes.map(halves);
            [0, 1].map(|path: Path| values.map(|value| value[path]))
        });
        let gain_trim = trim::GAIN.map(|places| places.map(trimmed));
        let any_trim = gain_trim.iter().flatten().any(|byte| *byte != EMPTY);
        let power_trim = trim::POWER.map(|last| core::array::from_fn(|i| trimmed(last - i)));
        let any_power = power_trim.iter().flatten().any(|byte: &u8| *byte != EMPTY);
        Self {
            front_end: map[at::FRONT_END],
            country: [map[at::COUNTRY], map[at::COUNTRY + 1]],
            crystal: map[at::CRYSTAL],
            power_cck: at::POWER.map(|first| core::array::from_fn(|i| map[first + i] as i8)),
            // Behind the two groups of 2.4 GHz are seven bytes of nothing.
            power: at::POWER.map(|first| {
                core::array::from_fn(|i| {
                    map[first + CCK_GROUPS + i + if i < LOW_GROUPS { 0 } else { 7 }] as i8
                })
            }),
            power_trim: power_trim.map(|path| path.map(|b| if any_power { b as i8 } else { 0 })),
            thermal: at::THERMAL.map(|place| map[place]),
            thermal_trim: written(both(trim::THERMAL)),
            bias_trim: written(both(trim::BIAS)),
            gain,
            gain_trim: any_trim.then(|| gain_trim.map(|path| path.map(|byte| halves(byte)[1]))),
        }
    }

    /// The receiver's gain of a path in a part of the bands, where it was measured.
    pub(crate) fn gain_trim(&self, path: Path, part: Part) -> Option<i8> {
        self.gain_trim.map(|all| all[path][part as usize])
    }
}

/// Fills the map from the store's blocks: a head of two bytes with the block's number and the words
/// it leaves out, then the words. `None` = a block reaches beyond the store or the map.
fn blocks(store: &[u8]) -> Option<Vec<u8>> {
    let mut map = vec![EMPTY; MAP];
    let end = store.len().checked_sub(LOCKED)?;
    let mut at = LOCKED;
    while at < end {
        let (first, second) = (store[at], *store.get(at + 1)?);
        if first == EMPTY || second == EMPTY {
            break;
        }
        at += 2;
        let block = usize::from(first & 0xF) << 4 | usize::from(second >> 4);
        for word in (0..4).filter(|word| second >> word & 1 == 0) {
            if at + 1 > end - 1 {
                return None;
            }
            let to = block * 8 + word * 2;
            map.get_mut(to..to + 2)?.copy_from_slice(&store[at..at + 2]);
            at += 2;
        }
    }
    Some(map)
}

/// Reads what the factory wrote.
pub(crate) fn read<B: Bus>(io: &mut Io<B>) -> Result<Factory, Error> {
    let store = bytes(io, 0, STORE)?;
    let trims = bytes(io, TRIMS, TRIM_BYTES)?;
    let map = blocks(&store).ok_or(Error::Store)?;
    match (map.first_chunk(), trims.first_chunk()) {
        (Some(map), Some(trims)) => Ok(Factory::parse(map, trims)),
        _ => Err(Error::Store),
    }
}

/// `count` bytes of the store from `first` on, with its supply switched on around them.
fn bytes<B: Bus>(io: &mut Io<B>, first: u32, count: u32) -> Result<Vec<u8>, Error> {
    io.set32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK)?;
    io.set32(SYS_ISO_CTRL, PWC_EV2EF_B14)?;
    io.delay_us(1_000)?;
    io.set32(SYS_ISO_CTRL, PWC_EV2EF_B15)?;
    io.clr32(SYS_ISO_CTRL, ISO_EB2CORE)?;
    let mut out = Vec::with_capacity(count as usize);
    let places: Vec<u32> = (first..first + count).collect();
    // Two operations a byte: as many as one sequence holds.
    for places in places.chunks(48) {
        io.flush()?;
        let mut words = [None; 48];
        for (place, word) in places.iter().zip(&mut words) {
            *word = Some(io.with(2, |seq| {
                seq.wr32(EFUSE_CTRL, place << EF_ADDR_SHIFT);
                let (tries, gap) = READ_WITHIN;
                seq.until(EFUSE_CTRL, 4, EF_RDY, EF_RDY, tries, gap)
            })?);
        }
        io.values(|ran| {
            out.extend(words.iter().flatten().map(|word| field(0xFF, ran.value(*word)) as u8));
        })?;
    }
    io.set32(SYS_ISO_CTRL, ISO_EB2CORE)?;
    io.clr32(SYS_ISO_CTRL, PWC_EV2EF_B15)?;
    io.delay_us(1_000)?;
    io.clr32(SYS_ISO_CTRL, PWC_EV2EF_B14)?;
    io.clr32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tail: &[u8]) -> Vec<u8> {
        let mut store = vec![EMPTY; 64];
        store[LOCKED..LOCKED + tail.len()].copy_from_slice(tail);
        store
    }

    #[test]
    fn a_block_fills_its_place_in_the_map() {
        // Block 0x42, its second and third word left out.
        let map = blocks(&store(&[0x34, 0x26, 1, 2, 3, 4])).unwrap();
        assert_eq!(map[0x210..0x218], [1, 2, EMPTY, EMPTY, EMPTY, EMPTY, 3, 4]);
        assert!(map[..0x210].iter().chain(&map[0x218..]).all(|byte| *byte == EMPTY));
    }

    #[test]
    fn test_reject_a_block_beyond_the_store_or_the_map() {
        let mut full = vec![0; 16];
        full[LOCKED..].copy_from_slice(&[0x34, 0x20, 1, 2, 3, 4, 5, 6, 0x34, 0x30, 1, 2]);
        assert!(blocks(&full).is_none());
        assert!(blocks(&[0; 3]).is_none());
        // The highest block still lies inside the map.
        assert!(blocks(&store(&[0x3F, 0xF0, 1, 2, 3, 4, 5, 6, 7, 8])).is_some());
    }

    #[test]
    fn a_chip_without_trims_says_so() {
        let factory = Factory::parse(&[EMPTY; MAP], &[EMPTY; TRIM_BYTES as usize]);
        assert!(factory.gain.is_none() && factory.gain_trim.is_none());
        assert!(factory.thermal_trim.is_none() && factory.bias_trim.is_none());
        assert_eq!(factory.power_trim, [[0; TRIM_GROUPS]; 2]);
    }
}
