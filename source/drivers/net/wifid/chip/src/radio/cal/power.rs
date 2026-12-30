// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the last measured channel of each part is kept)
//
// Derived from drivers/net/wireless/realtek/rtw89/rtw8852b_rfk.c at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! How strong the radio sends. The chip measures its own power and follows the amplifier's
//! temperature. Where it starts from is what the factory wrote; what a channel adds is measured
//! once with a few packets, or taken from a table when nothing may be sent there.

use super::super::access::{place, signed, Path, A, ALL, PATHS};
use super::super::channel::{Part, Tuned};
use super::super::factory::{Factory, CCK_GROUPS, LOW_GROUPS};
use super::super::gain::Gain;
use super::super::regs::*;
use super::test_packet::{self, Before};
use super::{listens, of, side, Kept};
use crate::bus::{Bus, Io};
use crate::Error;

/// Four registers a channel's measurement ends in.
const ALIGNED: [u32; 4] = [R_P0_TSSI_ALIM1, R_P0_TSSI_ALIM3, R_P0_TSSI_ALIM2, R_P0_TSSI_ALIM4];

/// A channel and what was measured on it.
type Measured = Option<(u8, [u32; 4])>;

/// See the module.
#[derive(Default)]
pub(super) struct Power {
    follows: bool,
    /// The last measured channel by path and [`Part`].
    measured: [[Measured; 4]; 2],
    /// What the control last settled on, by path, and the channel it did so on.
    settled: Option<(u8, [u32; 2])>,
}

/// Where the control starts from on a channel it never settled on: 16 dB below what the tables say,
/// to come up to the right power from below.
const FROM_BELOW: u32 = 0xC0;

/// How much the power changes for each step of temperature: 30 values a row.
static SWING: &[u8] = include_bytes!("../../../tables/swing.bin");
const SWING_ROW: usize = 30;

impl Power {
    /// The power follows the temperature now.
    pub(super) const fn follows(&self) -> bool {
        self.follows
    }

    /// See [`super::Calibration::band`].
    pub(super) fn band<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        factory: &Factory,
        tuned: Tuned,
    ) -> Result<(), Error> {
        self.stop(io)?;
        for path in PATHS {
            band(io, path, tuned)?;
            temperature(io, path, factory, tuned)?;
            match self.measured[path][tuned.part() as usize] {
                Some((_, values)) => aligned(io, path, values)?,
                None => usual(io, path, tuned)?,
            }
        }
        self.go(io, tuned)?;
        start_from(io, factory, tuned)
    }

    /// See [`super::Calibration::channel`].
    pub(super) fn channel<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        gain: &Gain,
        factory: &Factory,
        tuned: Tuned,
        may_send: bool,
    ) -> Result<(), Error> {
        self.stop(io)?;
        for path in PATHS {
            band(io, path, tuned)?;
            for steps in [
                of(path, "tssi_init_txpwr_a", "tssi_init_txpwr_b"),
                of(path, "tssi_init_txpwr_he_tb_a", "tssi_init_txpwr_he_tb_b"),
                of(path, "tssi_dck_a", "tssi_dck_b"),
            ] {
                io.steps(steps)?;
            }
            temperature(io, path, factory, tuned)?;
            io.steps(of(path, "tssi_dac_gain_a", "tssi_dac_gain_b"))?;
            io.steps(if tuned.is_two_four() {
                of(path, "tssi_slope_a_2g", "tssi_slope_b_2g")
            } else {
                of(path, "tssi_slope_a_5g", "tssi_slope_b_5g")
            })?;
            usual(io, path, tuned)?;
            io.steps(of(path, "tssi_slope_a", "tssi_slope_b"))?;
            if may_send {
                self.measure(io, gain, factory, tuned, path)?;
            }
        }
        self.go(io, tuned)?;
        start_from(io, factory, tuned)
    }

    /// The power no longer follows.
    fn stop<H: Bus>(&mut self, io: &mut Io<H>) -> Result<(), Error> {
        self.follows = false;
        for path in PATHS {
            let at = side(path);
            io.bb_all(&[
                (R_P0_TSSI_AVG + at, B_P0_TSSI_EN, 0),
                (R_P0_TSSI_TRK + at, B_P0_TSSI_RFC, 1),
                (R_P0_TSSI_MV_AVG + at, B_P0_TSSI_MV_CLR, 1),
            ])?;
        }
        Ok(())
    }

    /// What the control settled on becomes the value the chip sends with while nothing follows, and
    /// the one it starts from when it comes back to this channel. The firmware switches the control
    /// off whenever it changes the channel: from [`FROM_BELOW`] the station would then be 25 dB too
    /// quiet to be heard (measured 2026-12-29).
    pub(super) fn hold<H: Bus>(&mut self, io: &mut Io<H>, tuned: Tuned) -> Result<(), Error> {
        let mut settled = [0; 2];
        for path in PATHS {
            settled[path] = io.bb_get(R_TXAGC_BB + side(path), B_TXAGC_BB)?;
            start(io, path, settled[path])?;
        }
        self.settled = Some((tuned.center(), settled));
        Ok(())
    }

    fn go<H: Bus>(&mut self, io: &mut Io<H>, tuned: Tuned) -> Result<(), Error> {
        let settled = self.settled.filter(|(channel, _)| *channel == tuned.center());
        let from = settled.map_or([FROM_BELOW; 2], |(_, settled)| settled);
        for path in PATHS {
            let at = side(path);
            io.bb_all(&[
                (R_P0_TSSIC + at, B_P0_TSSIC_BYPASS, 0),
                (R_P0_TSSI_MV_AVG + at, B_P0_TSSI_MV_MIX, 0x10),
                (R_P0_TSSI_MV_AVG + at, B_P0_TSSI_MV_CLR, 0),
                (R_P0_TSSI_AVG + at, B_P0_TSSI_EN, 0),
                (R_P0_TSSI_AVG + at, B_P0_TSSI_EN, 1),
            ])?;
            io.rf_put(path, RR_TXGA_V1, RR_TXGA_V1_TRK_EN, 1)?;
            io.bb_all(&[(R_P0_TSSI_TRK + at, B_P0_TSSI_RFC, 3)])?;
            start(io, path, from[path])?;
        }
        self.follows = true;
        Ok(())
    }

    /// Measures what this channel adds, with packets at two powers.
    fn measure<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        gain: &Gain,
        factory: &Factory,
        tuned: Tuned,
        path: Path,
    ) -> Result<(), Error> {
        let known = &mut self.measured[path][tuned.part() as usize];
        if let Some((_, values)) = known.filter(|(channel, _)| *channel == tuned.center()) {
            return aligned(io, path, values);
        }
        listens(io)?;
        let before = Before::read(io)?;
        let kept = Kept::read(
            io,
            [
                R_P0_TSSI_AVG,
                R_P0_TSSI_AVG + side(1),
                R_CHBW_MOD,
                R_P0_TSSI_MV_AVG,
                R_P0_TSSI_MV_AVG + side(1),
                R_FC0_BW_V1,
                R_RXHT_MCS_LIMIT,
                R_RXHE,
            ],
        )?;
        for (reg, mask, value) in
            [(R_P0_TSSI_AVG, B_P0_TSSI_AVG, 8), (R_P0_TSSI_MV_AVG, B_P0_TSSI_MV_AVG, 2)]
        {
            io.bb_put(reg, mask, value)?;
            io.bb_put(reg + side(1), mask, value)?;
        }
        if let Some(reports) = reports(io, gain, factory, tuned, path)? {
            let values = align(io, path, reports)?;
            *known = Some((tuned.center(), values));
        }
        kept.put_back(io)?;
        before.put_back(io)
    }
}

/// The chip adds this to a rate's power, in quarters of a dB, until the control moves it.
fn start<H: Bus>(io: &mut Io<H>, path: Path, value: u32) -> Result<(), Error> {
    let at = R_P0_TSSI_TRK + side(path);
    io.bb_all(&[(at, B_P0_TSSI_OFT, value), (at, B_P0_TSSI_OFT_EN, 0), (at, B_P0_TSSI_OFT_EN, 1)])
}

/// Strong and weak, in quarters of a dBm.
const POWERS: [u32; 2] = [48, 20];

/// What the chip measured of its own packets at [`POWERS`]; `None` = it said nothing.
fn reports<H: Bus>(
    io: &mut Io<H>,
    gain: &Gain,
    factory: &Factory,
    tuned: Tuned,
    path: Path,
) -> Result<Option<[u32; 2]>, Error> {
    const REPORT: u32 = 0x1C18;
    const WITHIN_US: u32 = 3_000;
    let mut reports = [0; 2];
    for (turn, report) in reports.iter_mut().enumerate() {
        io.bb_put(R_P0_TSSI_AVG + side(path), B_P0_TSSI_EN, 0)?;
        io.bb_put(R_P0_TSSI_AVG + side(path), B_P0_TSSI_EN, 1)?;
        test_packet::begin(io, gain, factory, tuned, path, turn == 0, POWERS[turn])?;
        let ready = io.bb_reached(REPORT + side(path), B_TSSI_CWRPT_RDY, 1, WITHIN_US)?;
        if ready {
            *report = io.bb_get(REPORT + side(path), B_TSSI_CWRPT)?;
        }
        test_packet::end(io, tuned)?;
        if !ready {
            return Ok(None);
        }
    }
    Ok(Some(reports))
}

/// Writes down how much the measured step differs from the real one.
fn align<H: Bus>(io: &mut Io<H>, path: Path, reports: [u32; 2]) -> Result<[u32; 4], Error> {
    /// Where the usual values stand.
    const USUAL: [u32; 3] = [0x3FF0_0000, 0x000F_FC00, 0x0000_03FF];
    let step = reports[0] as i32 - ((POWERS[0] - POWERS[1]) * 2) as i32 - reports[1] as i32;
    let first = R_P0_TSSI_ALIM1 + side(path);
    let mut word = 0;
    for mask in USUAL {
        let usual = signed(io.bb_get(first, mask)?, 9);
        word |= place(mask, (usual + step) as u32);
    }
    io.bb_put(first, B_P0_TSSI_ALIM1, word)?;
    io.bb_put(R_P0_TSSI_ALIM2 + side(path), B_P0_TSSI_ALIM2, word)?;
    let mut values = [0; 4];
    for (reg, value) in ALIGNED.into_iter().zip(&mut values) {
        *value = io.bb(reg + side(path))?;
    }
    Ok(values)
}

fn aligned<H: Bus>(io: &mut Io<H>, path: Path, values: [u32; 4]) -> Result<(), Error> {
    let regs = ALIGNED.into_iter().zip(values);
    regs.into_iter().try_for_each(|(reg, value)| io.bb_put(reg + side(path), ALL, value))
}

/// What a channel adds on such chips.
fn usual<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<(), Error> {
    io.steps(match tuned.part() {
        Part::TwoFour => of(path, "tssi_align_a_2g_all", "tssi_align_b_2g_all"),
        Part::Low => of(path, "tssi_align_a_5g1_all", "tssi_align_b_5g1_all"),
        Part::Middle => of(path, "tssi_align_a_5g2_all", "tssi_align_b_5g2_all"),
        Part::High => of(path, "tssi_align_a_5g3_all", "tssi_align_b_5g3_all"),
    })
}

fn band<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<(), Error> {
    let two_four = tuned.is_two_four();
    io.rf_put(path, RR_TXPOW, if two_four { RR_TXPOW_TXG } else { RR_TXPOW_TXA }, 1)?;
    io.steps("tssi_sys")?;
    io.steps(if two_four {
        of(path, "tssi_sys_a_2g", "tssi_sys_b_2g")
    } else {
        of(path, "tssi_sys_a_5g", "tssi_sys_b_5g")
    })
}

/// By how much the power is corrected for each step of temperature away from the factory's.
fn temperature<H: Bus>(
    io: &mut Io<H>,
    path: Path,
    factory: &Factory,
    tuned: Tuned,
) -> Result<(), Error> {
    const UNKNOWN: u8 = 0xFF;
    const MIDDLE: u8 = 32;
    let at = side(path);
    let then = factory.thermal[path];
    let known = then != UNKNOWN;
    let base = if known { then } else { MIDDLE };
    io.bb_all(&[
        (R_P0_TMETER + at, B_P0_TMETER_DIS, 0),
        (R_P0_TMETER + at, B_P0_TMETER_TRK, 1),
        (R_P0_TMETER + at, B_P0_TMETER, base.into()),
        (R_P0_RFCTM + at, B_P0_RFCTM_VAL, base.into()),
    ])?;
    let offsets = if known { swing(path, tuned.part()) } else { [0; 64] };
    for (i, word) in offsets.as_chunks::<4>().0.iter().enumerate() {
        let word = u32::from_le_bytes(word.map(|b| b as u8));
        io.bb_put(R_P0_TSSI_BASE + at + 4 * i as u32, ALL, word)?;
    }
    io.bb_put(R_P0_RFCTM + at, R_P0_RFCTM_RDY, 1)?;
    io.bb_put(R_P0_RFCTM + at, R_P0_RFCTM_RDY, 0)
}

/// First 32 steps colder, counted up; then 32 warmer, counted down.
fn swing(path: Path, part: Part) -> [i8; 64] {
    // The table's rows: 5 GHz, for each of its parts, then 2.4 GHz; the second path before the
    // first one, colder before warmer.
    let first_path = usize::from(path == A);
    let (row, apart) = match part {
        Part::TwoFour => (12 + 2 * first_path, 1),
        five => (6 * first_path + five as usize - 1, 3),
    };
    let value = |row: usize, step: usize| {
        SWING.get(row * SWING_ROW + step.min(SWING_ROW - 1)).copied().unwrap_or(0) as i8
    };
    core::array::from_fn(|i| match i {
        0..32 => -value(row, i),
        _ => value(row + apart, 64 - i),
    })
}

/// Where the power starts from: what the factory measured for the channel's group.
fn start_from<H: Bus>(io: &mut Io<H>, factory: &Factory, tuned: Tuned) -> Result<(), Error> {
    const OFFSET: u32 = 0x3F_F000;
    /// The oldest rates, with a long and a short start; then the others by width.
    const OLDEST: [u32; 2] = [0x5858, 0x5860];
    const OTHERS: [u32; 6] = [0x5838, 0x5840, 0x5848, 0x5850, 0x5828, 0x5830];
    let channel = tuned.center();
    for path in PATHS {
        let trim = i32::from(factory.power_trim[path][trim_group(channel)]);
        let oldest = i32::from(factory.power_cck[path][oldest_group(channel)]) + trim;
        for reg in OLDEST {
            io.bb_put(reg + side(path), OFFSET, oldest as u32)?;
        }
        let (group, between) = group(channel);
        let power = |group: usize| i32::from(factory.power[path][group]);
        let others = if between { (power(group) + power(group + 1)) / 2 } else { power(group) };
        for reg in OTHERS {
            io.bb_put(reg + side(path), OFFSET, (others + trim) as u32)?;
        }
    }
    Ok(())
}

const fn oldest_group(channel: u8) -> usize {
    match channel {
        3..=5 => 1,
        6..=8 => 2,
        9..=11 => 3,
        12..=13 => 4,
        14 => CCK_GROUPS - 1,
        _ => 0,
    }
}

/// The group a channel lies in, and whether it lies between that one and the next.
const fn group(channel: u8) -> (usize, bool) {
    // At 5 GHz: groups of five numbers, three numbers apart.
    let (first, from) = match channel {
        0..=2 => return (0, false),
        3..=5 => return (1, false),
        6..=8 => return (2, false),
        9..=11 => return (3, false),
        12..=14 => return (4, false),
        15..=64 => (LOW_GROUPS, 36),
        65..=144 => (LOW_GROUPS + 4, 100),
        _ => (LOW_GROUPS + 10, 149),
    };
    let steps = channel.saturating_sub(from) as usize;
    (first + steps / 8, steps % 8 > 4)
}

const fn trim_group(channel: u8) -> usize {
    match channel {
        ..=8 => 0,
        9..=14 => 1,
        15..=48 => 2,
        49..=64 => 3,
        65..=112 => 4,
        113..=128 => 5,
        129..=144 => 6,
        _ => 7,
    }
}
