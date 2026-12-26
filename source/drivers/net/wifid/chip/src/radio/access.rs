// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, one sequence an access, a radio that
// does not answer is an error)
//
// Derived from drivers/net/wireless/realtek/rtw89/{phy.c,phy.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The radio's registers. The baseband's lie behind the MAC's, at an offset. The analogue part has
//! two paths; most of its registers are on a die of their own and are reached through three words of
//! the baseband, the others lie in the baseband's range.

use super::regs::*;
use crate::bus::{Bus, Io};
use crate::Error;

/// Where the baseband's registers begin.
const BASEBAND: u32 = 0x1_0000;
/// A register of the analogue part that lies in the baseband's range has this bit.
const NEAR: u32 = 1 << 16;
const NEAR_BASE: [u32; 2] = [0xE000, 0xF000];
/// The bits of a register of the analogue part.
pub(crate) const RF_ALL: u32 = 0xF_FFFF;
/// Every bit of a word.
pub(crate) const ALL: u32 = u32::MAX;
/// Looks at the far registers' way until it is free or done.
const WAY_TRIES: u16 = 30;
const WAY_GAP_US: u16 = 10;

/// One of the radio's two paths, each with its antenna.
pub(crate) type Path = usize;
pub(crate) const A: Path = 0;
pub(crate) const B: Path = 1;
pub(crate) const PATHS: [Path; 2] = [A, B];

/// `value` put into the place of `mask`.
pub(crate) const fn place(mask: u32, value: u32) -> u32 {
    value << mask.trailing_zeros() & mask
}

/// What stands in the place of `mask`.
pub(crate) const fn field(mask: u32, word: u32) -> u32 {
    (word & mask) >> mask.trailing_zeros()
}

/// The lowest `bits` of `value` as a signed number.
pub(crate) const fn signed(value: u32, bits: u32) -> i32 {
    ((value << (32 - bits)) as i32) >> (32 - bits)
}

const fn near(path: Path, reg: u32) -> u32 {
    BASEBAND + NEAR_BASE[path] + ((reg & 0xFF) << 2)
}

impl<H: Bus> Io<H> {
    /// A register of the baseband.
    pub(crate) fn bb(&mut self, reg: u32) -> Result<u32, Error> {
        self.rd32(BASEBAND + reg)
    }

    /// A field of one.
    pub(crate) fn bb_get(&mut self, reg: u32, mask: u32) -> Result<u32, Error> {
        Ok(field(mask, self.bb(reg)?))
    }

    /// Writes a field; with [`ALL`] the whole register.
    pub(crate) fn bb_put(&mut self, reg: u32, mask: u32, value: u32) -> Result<(), Error> {
        if mask == ALL {
            return self.wr32(BASEBAND + reg, value);
        }
        self.mask32(BASEBAND + reg, mask, place(mask, value))
    }

    /// Sets bits of the baseband.
    pub(crate) fn bb_set(&mut self, reg: u32, bits: u32) -> Result<(), Error> {
        self.set32(BASEBAND + reg, bits)
    }

    /// Clears bits of the baseband.
    pub(crate) fn bb_clr(&mut self, reg: u32, bits: u32) -> Result<(), Error> {
        self.clr32(BASEBAND + reg, bits)
    }

    /// Looks for at most `within_us` whether a field of the baseband becomes `want`.
    pub(crate) fn bb_reached(
        &mut self,
        reg: u32,
        mask: u32,
        want: u32,
        within_us: u32,
    ) -> Result<bool, Error> {
        let found = self.reached(BASEBAND + reg, mask, place(mask, want), within_us)?;
        Ok(found.is_some())
    }

    /// Several fields of the baseband at once.
    pub(crate) fn bb_all(&mut self, rows: &[(u32, u32, u32)]) -> Result<(), Error> {
        rows.iter().try_for_each(|(reg, mask, value)| self.bb_put(*reg, *mask, *value))
    }

    /// A field of a register of the analogue part.
    pub(crate) fn rf_get(&mut self, path: Path, reg: u32, mask: u32) -> Result<u32, Error> {
        if reg & NEAR != 0 {
            return Ok(field(mask & RF_ALL, self.rd32(near(path, reg))?));
        }
        let which = place(B_SWSI_READ_ADDR_PATH_V1, path as u32) | reg & B_SWSI_READ_ADDR_ADDR_V1;
        let word = self.with(4, |seq| {
            let way = BASEBAND + R_SWSI_V1;
            seq.until(way, 4, B_SWSI_W_BUSY_V1 | B_SWSI_R_BUSY_V1, 0, WAY_TRIES, WAY_GAP_US);
            seq.masked32(BASEBAND + R_SWSI_READ_ADDR_V1, B_SWSI_READ_ADDR_V1, which);
            seq.delay_us(2);
            let done = B_SWSI_R_DATA_DONE_V1;
            // The word that says it is done carries the value.
            seq.until(way, 4, done, done, WAY_TRIES, WAY_GAP_US)
        })?;
        let word = self.values(|ran| ran.value(word))?;
        Ok(field(mask & RF_ALL, word))
    }

    /// Writes a field of a register of the analogue part.
    pub(crate) fn rf_put(
        &mut self,
        path: Path,
        reg: u32,
        mask: u32,
        value: u32,
    ) -> Result<(), Error> {
        let mask = mask & RF_ALL;
        if reg & NEAR != 0 {
            self.mask32(near(path, reg), mask, place(mask, value))?;
            return self.delay_us(1);
        }
        let part = mask != RF_ALL;
        let word = u32::from(part) << 31
            | (path as u32) << 28
            | (reg & 0xFF) << 20
            | place(mask, value) & RF_ALL;
        self.with(3, |seq| {
            let busy = B_SWSI_W_BUSY_V1 | B_SWSI_R_BUSY_V1;
            seq.until(BASEBAND + R_SWSI_V1, 4, busy, 0, WAY_TRIES, WAY_GAP_US);
            if part {
                seq.masked32(BASEBAND + R_SWSI_BIT_MASK_V1, RF_ALL, mask);
            }
            seq.wr32(BASEBAND + R_SWSI_DATA_V1, word);
        })
    }

    /// Writes a whole register of the analogue part.
    pub(crate) fn rf_all(&mut self, path: Path, reg: u32, value: u32) -> Result<(), Error> {
        self.rf_put(path, reg, RF_ALL, value)
    }
}
