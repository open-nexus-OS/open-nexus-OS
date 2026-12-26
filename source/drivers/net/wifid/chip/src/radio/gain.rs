// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the values kept are those this chip uses)
//
// Derived from drivers/net/wireless/realtek/rtw89/{phy.c,rtw8852b_common.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The receiver's gain: what the table says about each amplifier and each part of the bands, and
//! what the factory measured on this chip.

use super::access::{field, place, A, ALL, B, PATHS};
use super::channel::{Part, Tuned};
use super::factory::Factory;
use super::regs::*;
use super::tables::{Board, Rows};
use crate::bus::{Bus, Io};
use crate::Error;

const PARTS: usize = 4;
const FIRST_STAGES: usize = 7;
const SECOND_STAGES: usize = 2;
/// Parts of a span a signal can lie in: the whole one, its 20 MHz, its 40 MHz.
const SPANS: usize = 13;

/// See the module. Indexed by the part of the bands, then the path.
pub(crate) struct Gain {
    first: [[[i8; FIRST_STAGES]; 2]; PARTS],
    second: [[[i8; SECOND_STAGES]; 2]; PARTS],
    offset_20: [[i8; 2]; PARTS],
    offset_40: [[[i8; SPANS]; 2]; PARTS],
    offset_80: [[[i8; SPANS]; 2]; PARTS],
    /// What the baseband's table put where the offsets go: they are added to it.
    base: i32,
    signal_base: i32,
}

/// A register each path has, for 2.4 and for 5 GHz, and the field in it.
struct Stage {
    two_four: [u32; 2],
    five: [u32; 2],
    mask: u32,
}

const fn stage(two_four: [u32; 2], five: [u32; 2], mask: u32) -> Stage {
    Stage { two_four, five, mask }
}

const FIRST: [Stage; FIRST_STAGES] = [
    stage([0x4678, 0x475C], [0x45DC, 0x4740], 0x00FF_0000),
    stage([0x4678, 0x475C], [0x45DC, 0x4740], 0xFF00_0000),
    stage([0x467C, 0x4760], [0x4660, 0x4744], 0x0000_00FF),
    stage([0x467C, 0x4760], [0x4660, 0x4744], 0x0000_FF00),
    stage([0x467C, 0x4760], [0x4660, 0x4744], 0x00FF_0000),
    stage([0x467C, 0x4760], [0x4660, 0x4744], 0xFF00_0000),
    stage([0x4680, 0x4764], [0x4664, 0x4748], 0x0000_00FF),
];
const SECOND: [Stage; SECOND_STAGES] = [
    stage([0x4680, 0x4764], [0x4664, 0x4748], 0x00FF_0000),
    stage([0x4680, 0x4764], [0x4664, 0x4748], 0xFF00_0000),
];

impl Gain {
    /// Reads the table. Rows of values this chip does not use are passed over.
    pub(crate) fn load(board: Board) -> Result<Self, Error> {
        let mut gain = Self {
            first: Default::default(),
            second: Default::default(),
            offset_20: Default::default(),
            offset_40: Default::default(),
            offset_80: Default::default(),
            base: 0,
            signal_base: 0,
        };
        Rows::gain().each(board, |what, value| {
            gain.row(what, value);
            Ok(())
        })?;
        Ok(gain)
    }

    fn row(&mut self, what: u32, value: u32) {
        let [kind, path, part, group] = what.to_le_bytes();
        let (path, part) = (usize::from(path), usize::from(part));
        if path >= 2 || part >= PARTS {
            return;
        }
        let bytes = value.to_le_bytes().map(|byte| byte as i8);
        let (to, first, count): (&mut [i8], _, _) = match (group, kind) {
            (0, 0) => (&mut self.first[part][path], 0, 4),
            (0, 1) => (&mut self.first[part][path], 4, 3),
            (0, 2) => (&mut self.second[part][path], 0, 2),
            // The high half is the width, the low one where its values begin.
            (1, 0x00) => (&mut self.offset_20[part][path..=path], 0, 1),
            (1, 0x10) => (&mut self.offset_40[part][path], 0, 1),
            (1, 0x11) => (&mut self.offset_40[part][path], 1, 2),
            (1, 0x20) => (&mut self.offset_80[part][path], 0, 1),
            (1, 0x21) => (&mut self.offset_80[part][path], 1, 4),
            (1, 0x29) => (&mut self.offset_80[part][path], 9, 2),
            _ => return,
        };
        to[first..first + count].copy_from_slice(&bytes[..count]);
    }

    /// Takes what the baseband's table wrote as the base of the offsets.
    pub(crate) fn read_base<H: Bus>(&mut self, io: &mut Io<H>) -> Result<(), Error> {
        self.base = field(B_P0_RPL1_BIAS_MASK, io.bb(R_P0_RPL1)?) as i32;
        self.signal_base = field(B_P0_RPL1_BIAS_MASK, io.bb(R_P1_RPL1)?) as i32;
        Ok(())
    }

    /// Sets the receiver's gain for a channel.
    pub(crate) fn set<H: Bus>(
        &self,
        io: &mut Io<H>,
        factory: &Factory,
        tuned: Tuned,
    ) -> Result<(), Error> {
        let part = tuned.part();
        for path in PATHS {
            let first = FIRST.iter().zip(self.first[part as usize][path]);
            let second = SECOND.iter().zip(self.second[part as usize][path]);
            for (stage, value) in first.chain(second) {
                let regs = if part == Part::TwoFour { stage.two_four } else { stage.five };
                io.bb_put(regs[path], stage.mask, value as u32)?;
            }
        }
        self.set_measured(io, factory, part)?;
        self.set_offsets(io, part as usize)
    }

    /// What the factory measured for this part of the bands.
    pub(super) fn set_measured<H: Bus>(
        &self,
        io: &mut Io<H>,
        factory: &Factory,
        part: Part,
    ) -> Result<(), Error> {
        let byte = |value: i32| value.clamp(-128, 127) as u32;
        for (path, reg) in [(A, R_P0_AGC_RSVD), (B, R_P1_AGC_RSVD)] {
            if let Some(value) = factory.gain_trim(path, part) {
                io.bb_put(reg, 0xFF, byte(i32::from(value) << 2))?;
            }
        }
        let Some(gain) = factory.gain else { return Ok(()) };
        let of = |path: usize| i32::from(gain[path][part as usize + 1]);
        let regs = [R_PATH0_G_TIA1_LNA6_OP1DB_V1, R_PATH1_G_TIA1_LNA6_OP1DB_V1];
        for path in PATHS {
            let value = (of(path) << 2) - (self.base >> 2);
            io.bb_put(regs[path], B_PATH0_R_G_OFST_MASK, byte(value))?;
        }
        let all = -of(A) << 4;
        io.bb_put(R_P0_RPL1, B_P0_RPL1_BIAS_MASK, byte(all + self.base))?;
        io.bb_put(R_P1_RPL1, B_P0_RPL1_BIAS_MASK, byte(all + self.signal_base))?;
        if part == Part::TwoFour {
            let oldest = (-i32::from(gain[A][0]) << 3) + (self.base >> 1);
            io.bb_put(R_RX_RPL_OFST, B_RX_RPL_OFST_CCK_MASK, oldest.clamp(-64, 63) as u32)?;
        }
        Ok(())
    }

    /// The table's offsets of a signal's strength, by where in the span it lies.
    fn set_offsets<H: Bus>(&self, io: &mut Io<H>, part: usize) -> Result<(), Error> {
        let mean = |values: [i8; 2]| (i32::from(values[A]) + i32::from(values[B])) >> 1;
        let put = |mask, value: i32| place(mask, value as u32);
        let narrow = mean(self.offset_20[part]);
        let forty = |span: usize| mean(self.offset_40[part].map(|path| path[span]));
        let eighty = |span: usize| mean(self.offset_80[part].map(|path| path[span]));
        let word = put(B_P0_RPL1_20_MASK, narrow)
            | put(B_P0_RPL1_40_MASK, forty(0))
            | put(B_P0_RPL1_41_MASK, forty(1));
        for reg in [R_P0_RPL1, R_P1_RPL1] {
            io.bb_put(reg, B_P0_RPL1_MASK, field(B_P0_RPL1_MASK, word))?;
        }
        let word = put(B_P0_RTL2_42_MASK, forty(2))
            | put(B_P0_RTL2_80_MASK, eighty(0))
            | put(B_P0_RTL2_81_MASK, eighty(1))
            | put(B_P0_RTL2_8A_MASK, eighty(10));
        io.bb_put(R_P0_RPL2, ALL, word)?;
        io.bb_put(R_P1_RPL2, ALL, word)?;
        let word = put(B_P0_RTL3_82_MASK, eighty(2))
            | put(B_P0_RTL3_83_MASK, eighty(3))
            | put(B_P0_RTL3_84_MASK, eighty(4))
            | put(B_P0_RTL3_89_MASK, eighty(9));
        io.bb_put(R_P0_RPL3, ALL, word)?;
        io.bb_put(R_P1_RPL3, ALL, word)
    }
}
