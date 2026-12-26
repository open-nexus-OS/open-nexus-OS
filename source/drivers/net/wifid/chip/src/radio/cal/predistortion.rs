// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, one table a path, results only the driver's log needs are left out)
//
// Derived from drivers/net/wireless/realtek/rtw89/rtw8852b_rfk.c at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! An amplifier bends a strong signal. The chip sends one to itself, finds how, and bends every
//! signal the other way before it gets there. First it looks for a strength at which the bend
//! shows, but not too much.

use alloc::vec::Vec;

use super::super::access::{field, signed, Path, ALL, PATHS, RF_ALL};
use super::super::channel::{Tuned, Width};
use super::super::regs::*;
use super::converters::measure_offset;
use super::{
    analogue, put_analogue_back, side, unit, Kept, AROUND, HIGHEST_BYTE, LOWEST_BYTE, OVER,
    UNIT_STATE,
};
use crate::bus::{Bus, Io};
use crate::Error;

/// Routines of the calibration unit.
#[derive(Clone, Copy)]
enum Routine {
    Balance = 0x06,
    Sync = 0x10,
    Learn = 0x11,
    Loss = 0x13,
    HearGain = 0x15,
    Prepare = 0x16,
    SendGain = 0x19,
}

/// See the module.
pub(super) struct Predistortion {
    /// The filter's scale: whether the baseband already leaves room above the signal.
    scale: u32,
}

/// The analogue part's gain while it hears itself.
const HEAR_GAIN: u32 = 0x3E0;
const HEAR_GAIN_LAST: i32 = 0x1F;
/// Its state, all of it.
const MODE: u32 = 0xF_0000;

/// How strong it may send while it looks for the right strength.
const WEAKEST: i32 = 0x2E;
const STRONGEST: i32 = 0x3F;
const FIRST: u32 = 0x38;

/// The unit's own registers that are put back afterwards.
const UNITS_OWN: [u32; 3] = [0x813C, 0x8124, 0x8120];

fn run<H: Bus>(io: &mut Io<H>, path: Path, routine: Routine) -> Result<(), Error> {
    const WITHIN_US: u32 = 20_000;
    const REPORT: u32 = 0x80FC;
    const REPORTED: u32 = 0x8000;
    const REPORT_WITHIN_US: u32 = 2_000;
    let command = (routine as u32) << 8 | (0x19 + ((path as u32) << 4));
    io.bb_put(R_NCTL_CFG, ALL, command)?;
    io.bb_reached(UNIT_STATE, LOWEST_BYTE, OVER, WITHIN_US)?;
    io.delay_us(1)?;
    io.bb_put(R_KIP_RPT1, ALL, 0x0003_0000)?;
    io.bb_reached(REPORT, 0xFFFF, REPORTED, REPORT_WITHIN_US)?;
    io.bb_put(R_NCTL_N1, LOWEST_BYTE, 0)
}

/// Runs one with the thermometer's clock on.
fn run_timed<H: Bus>(io: &mut Io<H>, path: Path, routine: Routine) -> Result<(), Error> {
    io.bb_put(R_P0_RFCTM, B_P0_RFCTM_EN, 1)?;
    run(io, path, routine)?;
    io.bb_put(R_P0_RFCTM, B_P0_RFCTM_EN, 0)
}

impl Predistortion {
    /// Looks how much room the baseband leaves.
    pub(super) fn start<H: Bus>(io: &mut Io<H>) -> Result<Self, Error> {
        const ENOUGH: u32 = 44;
        let word = io.bb(R_DPD_BF)?;
        if field(B_DPD_BF_OFDM, word) + field(B_DPD_BF_SCA, word) < ENOUGH {
            return Ok(Self { scale: 0x5B });
        }
        for path in PATHS {
            io.bb_put(R_DPD_CH0A + unit(path), B_DPD_CFG, 0x7F_7F7F)?;
        }
        Ok(Self { scale: 0x7F })
    }

    /// Corrects both paths on a channel; `true` = that path is not corrected. `follows` = the
    /// power follows the temperature, and must not while this runs.
    pub(super) fn run<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        tuned: Tuned,
        follows: bool,
    ) -> Result<[bool; 2], Error> {
        let kept = Kept::read(io, AROUND)?;
        let mut kept_by_path = Vec::with_capacity(PATHS.len());
        for path in PATHS {
            let units_own = Kept::read(io, UNITS_OWN.map(|reg| reg + unit(path)))?;
            kept_by_path.push((units_own, analogue(io, path)?));
            if follows {
                io.bb_put(R_P0_TSSI_TRK + side(path), B_P0_TSSI_TRK_EN, 1)?;
            }
        }
        let wide = tuned.width() == Width::Mhz80;
        let clocks = |io: &mut Io<H>, steps, on: u32| -> Result<(), Error> {
            io.steps(steps)?;
            if wide {
                io.bb_put(R_P0_CFCH_BW1, B_P0_CFCH_EX, on)?;
                io.bb_put(R_PATH1_BW_SEL_V1, B_PATH1_BW_SEL_EX, on)?;
            }
            Ok(())
        };
        clocks(io, "dpk_afe", 1)?;
        let mut failed = [false; 2];
        for path in PATHS {
            failed[path] = !self.path(io, path, tuned)?;
            let word = order(io)? << 1 | u32::from(!failed[path]);
            io.bb_put(R_DPD_CH0A + unit(path), HIGHEST_BYTE, word)?;
        }
        clocks(io, "dpk_afe_restore", 0)?;
        kept.put_back(io)?;
        for (path, (units_own, kept)) in kept_by_path.into_iter().enumerate() {
            io.steps("dpk_kip")?;
            io.bb_put(R_DPD_COM + unit(path), B_DPD_COM_OF, 1)?;
            units_own.put_back(io)?;
            put_analogue_back(io, path, &kept)?;
            if follows {
                io.bb_put(R_P0_TSSI_TRK + side(path), B_P0_TSSI_TRK_EN, 0)?;
            }
        }
        Ok(failed)
    }

    /// One path; `true` = it is corrected.
    fn path<H: Bus>(&self, io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<bool, Error> {
        io.rf_put(path, RR_RSV1, RR_RSV1_RST, 0)?;
        io.rf_put(path, RR_BBDC, RR_BBDC_SEL, 0)?;
        io.bb_put(R_NCTL_RPT, ALL, 0x80)?;
        io.bb_put(R_KIP_SYSCFG, ALL, 0x807F_030A)?;
        io.bb_put(R_CFIR_SYS + unit(path), ALL, 0xCE00_0A08)?;
        send_gain(io, path, FIRST)?;
        hear_itself(io, path, tuned)?;
        io.rf_put(path, RR_RXBB2, RR_EN_TIA_IDA, 3)?;
        measure_offset(io, path)?;
        match tuned.width() {
            Width::Mhz80 => io.bb_clr(R_TPG_MOD, B_TPG_MOD_F)?,
            Width::Mhz40 => io.bb_put(R_TPG_MOD, B_TPG_MOD_F, 2)?,
            Width::Mhz20 => io.bb_put(R_TPG_MOD, B_TPG_MOD_F, 1)?,
        }
        run(io, path, Routine::Prepare)?;
        let mode = io.rf_get(path, RR_MOD, RF_ALL)?;
        io.bb_put(R_KIP_MOD, B_KIP_MOD, mode)?;
        run_timed(io, path, Routine::HearGain)?;
        io.bb_put(R_KIP_RPT1, B_KIP_RPT1_SEL_V1, 8)?;
        table(io, path)?;

        let Some(strength) = strength(io, path, tuned)? else { return Ok(false) };
        for on in [1, 0, 1] {
            io.rf_put(path, RR_TM, RR_TM_TRI, on)?;
        }
        io.delay_us(200)?;
        if tuned.width() < Width::Mhz80 && !tuned.is_two_four() {
            io.bb_put(R_LDL_NORM, B_LDL_NORM_OP, 2)?;
            io.bb_clr(R_LDL_NORM, B_LDL_NORM_PN)?;
            io.bb_clr(R_MDPK_SYNC, B_MDPK_SYNC_MAN)?;
        } else {
            io.bb_put(R_LDL_NORM, B_LDL_NORM_OP, 0)?;
            io.bb_put(R_LDL_NORM, B_LDL_NORM_PN, 3)?;
            io.bb_put(R_MDPK_SYNC, B_MDPK_SYNC_MAN, 1)?;
        }
        run(io, path, Routine::Learn)?;
        io.rf_put(path, RR_MOD, RR_MOD_MASK, RR_MOD_V_RX)?;
        self.keep(io, path, strength)?;
        Ok(true)
    }

    /// Takes what it learned into use.
    fn keep<H: Bus>(&self, io: &mut Io<H>, path: Path, strength: u32) -> Result<(), Error> {
        const SCALE_AT_STRENGTH: u32 = 0x78;
        let at = unit(path);
        let scales = self.scale * 0x01_0101;
        io.bb_all(&[
            (R_COEF_SEL + at, B_COEF_SEL_MDPD, 0),
            (R_TXAGC_RFK + at, 0x3F << 8, strength),
            (R_DPD_BND + at, 0x1FF << 16, SCALE_AT_STRENGTH),
            (R_LOAD_COEF + at, B_LOAD_COEF_MDPD, 1),
            (R_LOAD_COEF + at, B_LOAD_COEF_MDPD, 0),
            (R_DPD_CH0A + at, ALL, scales),
        ])?;
        let order = order(io)?;
        io.bb_all(&[
            (R_DPD_CH0A + at, B_DPD_ORDER_V1, order),
            (R_DPD_V1 + at, ALL, 0),
            (R_MDPK_SYNC, B_MDPK_SYNC_SEL, 0),
        ])
    }
}

/// How many terms the correction has, as the register for its use counts them.
fn order<H: Bus>(io: &mut Io<H>) -> Result<u32, Error> {
    Ok(3 >> io.bb_get(R_LDL_NORM, B_LDL_NORM_OP)?)
}

fn table<H: Bus>(io: &mut Io<H>, path: Path) -> Result<(), Error> {
    io.bb_put(R_DPD_CH0 + unit(path), HIGHEST_BYTE, 0x90)
}

fn send_gain<H: Bus>(io: &mut Io<H>, path: Path, gain: u32) -> Result<(), Error> {
    io.rf_all(path, RR_TXAGC, gain)?;
    run_timed(io, path, Routine::SendGain)
}

/// Sets the analogue part so that it hears what it sends.
fn hear_itself<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<(), Error> {
    let two_four: &[(u32, u32, u32)] = &[
        (RR_MOD, RF_ALL, 0x5_0220),
        (RR_RXBB, RR_RXBB_FATT, 0xF2),
        (RR_LUTDBG, RR_LUTDBG_TIA, 1),
        (RR_TIA, RR_TIA_N6, 1),
    ];
    let five: &[(u32, u32, u32)] = &[
        (RR_MOD, RF_ALL, 0x5_0220),
        (RR_RXA2, RR_RAA2_SWATT, 5),
        (RR_LUTDBG, RR_LUTDBG_TIA, 1),
        (RR_TIA, RR_TIA_N6, 1),
        (RR_RXA_LNA, RF_ALL, 0x9_20FC),
        (RR_XALNA2, RF_ALL, 0x0_02C0),
        (RR_IQGEN, RF_ALL, 0x3_8800),
    ];
    let then = [
        (RR_RCKD, RR_RCKD_BW, 1),
        (RR_BTC, RR_BTC_TXBB, tuned.width() as u32 + 1),
        (RR_BTC, RR_BTC_RXBB, 0),
    ];
    let first = if tuned.is_two_four() { two_four } else { five };
    let mut all = first.iter().chain(&then);
    all.try_for_each(|(reg, mask, value)| io.rf_put(path, *reg, *mask, *value))
}

/// What to do next while it looks for the right strength.
enum Step {
    Sync,
    Hear(u32),
    Loss,
}

/// Looks for the strength to learn at. `None` = it does not hear itself.
fn strength<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<Option<u32>, Error> {
    const CHANGES: u32 = 6;
    /// What is heard is far too strong or too weak: heard again after a change.
    const HEARD_WELL: core::ops::RangeInclusive<u32> = 342..=1_922;
    let mut strength = FIRST;
    let mut step = Step::Sync;
    let (mut changes, mut at_the_end) = (0, false);
    // No more than two turns lie between two changes.
    for _ in 0..3 * CHANGES {
        if changes >= CHANGES {
            break;
        }
        step = match step {
            Step::Sync => {
                run(io, path, Routine::Sync)?;
                if !synced(io)? {
                    return Ok(None);
                }
                io.bb_put(R_KIP_RPT1, B_KIP_RPT1_SEL, 0)?;
                let heard = io.bb_get(R_RPT_COM, B_PRT_COM_DCI)?;
                if at_the_end {
                    Step::Loss
                } else {
                    Step::Hear(heard)
                }
            }
            Step::Hear(heard) => {
                let gain = io.rf_get(path, RR_MOD, HEAR_GAIN)? as i32;
                let change = gain_change(heard);
                let next = (gain + change).clamp(0, HEAR_GAIN_LAST);
                at_the_end = next != gain + change;
                io.rf_put(path, RR_MOD, HEAR_GAIN, next as u32)?;
                if change != 0 || changes == 0 {
                    if tuned.width() < Width::Mhz80 {
                        let reg = R_RXIQC + unit(path);
                        io.bb_put(reg, B_RXIQC_BYPASS2, 1)?;
                        io.bb_put(reg, B_RXIQC_BYPASS, 1)?;
                    } else {
                        balance(io, path)?;
                    }
                }
                changes += 1;
                if HEARD_WELL.contains(&heard) {
                    Step::Loss
                } else {
                    Step::Sync
                }
            }
            Step::Loss => {
                table(io, path)?;
                run(io, path, Routine::Loss)?;
                io.bb_put(R_KIP_RPT1, B_KIP_RPT1_SEL, 6)?;
                io.bb_put(R_DPK_CFG2, B_DPK_CFG2_ST, 1)?;
                let loss = io.bb_get(R_RPT_COM, B_PRT_COM_GL)?;
                let too_much = loss >= 7 || loss == 0 && bent(io)?;
                let less = match (too_much, loss) {
                    (true, _) => 3,
                    (false, 0) => -2,
                    (false, loss) => loss as i32,
                };
                let last = if too_much { WEAKEST } else { STRONGEST };
                if (too_much || loss == 0) && strength as i32 == last {
                    return Ok(Some(strength));
                }
                let now = io.rf_get(path, RR_TXAGC, RF_ALL)? as u8;
                strength = (i32::from(now) - less).clamp(WEAKEST, STRONGEST) as u32;
                send_gain(io, path, strength)?;
                changes += 1;
                if !too_much && loss != 0 {
                    return Ok(Some(strength));
                }
                Step::Loss
            }
        };
    }
    Ok(Some(strength))
}

/// It hears its own signal, clear and without an offset.
fn synced<H: Bus>(io: &mut Io<H>) -> Result<bool, Error> {
    const OFFSET: u32 = 200;
    const CLEAR: u32 = 170;
    io.bb_clr(R_KIP_RPT1, B_KIP_RPT1_SEL)?;
    let clear = io.bb_get(R_RPT_COM, B_PRT_COM_CORV)?;
    io.bb_put(R_KIP_RPT1, B_KIP_RPT1_SEL, 9)?;
    let word = io.bb(R_RPT_COM)?;
    let small = |mask| signed(field(mask, word), 12).unsigned_abs() <= OFFSET;
    Ok(clear >= CLEAR && small(B_PRT_COM_DCI) && small(B_PRT_COM_DCQ))
}

/// By how much to hear louder, for how strong the signal is.
fn gain_change(heard: u32) -> i32 {
    const BOUNDS: [u32; 14] = [
        0xAA5, 0x97D, 0x875, 0x789, 0x6B7, 0x5FC, 0x556, 0x4C1, 0x43D, 0x3C7, 0x35E, 0x2AC, 0x262,
        0x220,
    ];
    6 - BOUNDS.iter().filter(|bound| heard < **bound).count() as i32
}

/// The strongest part of the signal is bent.
fn bent<H: Bus>(io: &mut Io<H>) -> Result<bool, Error> {
    io.bb_put(R_KIP_RPT1, 0xFF_0000, 6)?;
    io.bb_put(R_DPK_CFG2, B_DPK_CFG2_ST, 0)?;
    io.bb_put(R_DPK_CFG3, 0xFF_0000, 8)?;
    let mut size = |step| -> Result<i32, Error> {
        io.bb_put(R_DPK_CFG3, HIGHEST_BYTE, step)?;
        let word = io.bb(R_RPT_COM)?;
        let square = |half: u32| signed(half, 12).pow(2);
        Ok(square(word >> 16) + square(word & 0xFFFF))
    };
    let (weak, strong) = (size(0)?, size(0x1F)?);
    Ok(weak >= strong * 8 / 5)
}

/// Balances what it hears of itself.
fn balance<H: Bus>(io: &mut Io<H>, path: Path) -> Result<(), Error> {
    let gain = io.rf_get(path, RR_MOD, HEAR_GAIN)?;
    io.bb_put(R_MDPK_RX_DCK, B_MDPK_RX_DCK_EN, 1)?;
    io.bb_put(R_IQK_RES + unit(path), B_IQK_RES_RXCFIR, 0)?;
    let channel = io.rf_get(path, RR_CFGCH, RF_ALL)?;
    io.rf_all(path, RR_RSV4, channel)?;
    let attenuated = match gain {
        0x11.. => 0x13,
        ..=0xA => 0,
        _ => 5,
    };
    for (reg, mask, value) in [
        (RR_MOD, MODE, 0xD),
        (RR_RXK, RR_RXK_PLLEN, 1),
        (RR_TXIQK, RR_TXIQK_ATT1, attenuated),
        (RR_XGLNA2, RR_XGLNA2_SW, 0),
        (RR_RXKPLL, RR_RXKPLL_POW, 0),
        (RR_RXKPLL, RF_ALL, 0x8_0014),
    ] {
        io.rf_put(path, reg, mask, value)?;
    }
    io.delay_us(70)?;
    io.bb_put(R_P0_RFCTM, B_P0_RFCTM_EN, 1)?;
    io.bb_put(R_IQK_DIF4, B_IQK_DIF4_RXT, 0x025)?;
    run(io, path, Routine::Balance)?;
    io.bb_put(R_P0_RFCTM, B_P0_RFCTM_EN, 0)?;
    io.rf_put(path, RR_RXK, RR_RXK_PLLEN, 0)?;
    io.bb_put(R_MDPK_RX_DCK, B_MDPK_RX_DCK_EN, 0)?;
    io.bb_put(R_KPATH_CFG, B_KPATH_CFG_ED, 0)?;
    io.bb_put(R_LOAD_COEF + unit(path), B_LOAD_COEF_DI, 1)?;
    io.rf_put(path, RR_MOD, MODE, 5)
}
