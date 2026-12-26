// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the narrow variant that is never chosen is left out)
//
// Derived from drivers/net/wireless/realtek/rtw89/rtw8852b_rfk.c at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! A signal travels in two branches. How they differ is measured with a signal the chip makes and
//! hears itself, and corrected: first what leaks of the carrier, then what is sent, then what is
//! heard, in four groups of gain each.

use super::super::access::{field, place, Path, ALL, PATHS, RF_ALL};
use super::super::channel::{Tuned, Width};
use super::super::regs::*;
use super::{analogue, put_analogue_back, unit, Kept, AROUND, LOWEST_BYTE, OVER, UNIT_STATE};
use crate::bus::{Bus, Io};
use crate::Error;

/// How often it ran, for the registers a person looks at.
#[derive(Default)]
pub(super) struct Balance {
    runs: u8,
    failed: u8,
}

/// The way of measuring, as the chip's registers name it.
const VERSION: u32 = 0x2A;
/// Filters of a path that did not balance, and of one that did.
const FLAT: u32 = 0x4000_0002;
const FOUND: u32 = 0x4000_0000;

const GROUPS: usize = 4;

/// What a band sends with in each group.
struct Sends {
    track: [u32; GROUPS],
    gain: [u32; GROUPS],
    tone: [u32; GROUPS],
}

/// What it hears with: the gain, then two attenuators.
struct Hears {
    gain: [u32; GROUPS],
    outer: [u32; GROUPS],
    inner: [u32; GROUPS],
}

const SENDS: [Sends; 2] = [
    Sends { track: [4, 4, 6, 6], gain: [0x8, 0xE, 0x6, 0xE], tone: [0x09, 0x12, 0x1B, 0x24] },
    Sends { track: [3, 3, 6, 6], gain: [0x8, 0xE, 0x6, 0xE], tone: [0x12, 0x12, 0x12, 0x1B] },
];
const HEARS: [Hears; 2] = [
    Hears { gain: [0x212, 0x21C, 0x350, 0x360], outer: [0, 0, 0x28, 0x5F], inner: [3, 3, 2, 1] },
    Hears {
        gain: [0x190, 0x198, 0x350, 0x352],
        outer: [0xF, 0xF, 0x3F, 0x7F],
        inner: [3, 1, 0, 0],
    },
];

/// Routines of the calibration unit.
#[derive(Clone, Copy)]
enum Routine {
    LeakCoarse,
    LeakFine,
    LeakBuffer,
    Send(Width),
    Hear(Width),
}

/// Runs one; `false` = it failed, or did not end.
fn run<H: Bus>(io: &mut Io<H>, path: Path, routine: Routine) -> Result<bool, Error> {
    const WITHIN_US: u32 = 8_200;
    let (number, timed) = match routine {
        Routine::LeakCoarse => (1, true),
        Routine::LeakFine => (2, true),
        Routine::LeakBuffer => (3, true),
        Routine::Send(width) => (0x8 + width as u32, false),
        Routine::Hear(width) => (0xB + width as u32, true),
    };
    io.bb_put(R_P0_RFCTM, B_P0_RFCTM_EN, timed.into())?;
    io.bb_put(R_NCTL_CFG, ALL, (number << 8 | 1 << (4 + path) | 8) + 1)?;
    io.delay_us(1)?;
    let over = io.bb_reached(UNIT_STATE, LOWEST_BYTE, OVER, WITHIN_US)?;
    io.delay_us(200)?;
    let good = over && io.bb_get(R_NCTL_RPT, B_NCTL_RPT_FLG)? == 0;
    io.bb_put(R_NCTL_N1, LOWEST_BYTE, 0)?;
    io.bb_put(R_P0_RFCTM, B_P0_RFCTM_EN, 0)?;
    Ok(good)
}

impl Balance {
    /// Balances both paths on a channel; `true` = that path failed.
    pub(super) fn run<H: Bus>(&mut self, io: &mut Io<H>, tuned: Tuned) -> Result<[bool; 2], Error> {
        io.bb_put(R_IQKINF, ALL, 0)?;
        let mut failed = [false; 2];
        for path in PATHS {
            self.runs = self.runs.wrapping_add(1);
            failed[path] = self.path(io, path, tuned)?;
        }
        Ok(failed)
    }

    fn path<H: Bus>(&mut self, io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<bool, Error> {
        // What the registers a person looks at say of this run.
        let half = 16 * path as u32;
        io.bb_all(&[
            (R_IQKINF, B_IQKINF_VER, VERSION),
            (R_IQKCH, B_IQKCH_BAND << half, (!tuned.is_two_four()).into()),
            (R_IQKCH, B_IQKCH_BW << half, tuned.width() as u32),
            (R_IQKCH, B_IQKCH_CH << half, tuned.center().into()),
        ])?;
        let kept = Kept::read(io, AROUND)?;
        let kept_analogue = analogue(io, path)?;
        io.steps("iqk_begin")?;
        io.bb_put(R_COEF_SEL + unit(path), B_COEF_SEL_IQC, 0)?;
        io.bb_put(R_CFIR_LUT + unit(path), B_CFIR_LUT_G3, 0)?;
        io.rf_put(path, RR_RSV1, RR_RSV1_RST, 0)?;
        io.rf_put(path, RR_BBDC, RR_BBDC_SEL, 0)?;
        io.bb_put(R_NCTL_RPT, ALL, 0x80)?;
        io.bb_put(R_KIP_SYSCFG, ALL, 0x81FF_010A)?;

        send_clocks(io)?;
        let leak = leak(io, path, tuned)?;
        let sends = send(io, path, tuned)?;
        hear_clocks(io, tuned.width())?;
        hear_with(io, path, tuned)?;
        let hears = hear(io, path, tuned)?;
        let failed = self.note(io, path, [leak[0], leak[1], !sends, !hears])?;

        finish(io, path, sends, hears)?;
        io.steps("iqk_end")?;
        kept.put_back(io)?;
        put_analogue_back(io, path, &kept_analogue)?;
        Ok(failed)
    }

    /// Writes down which part failed; `true` = one did.
    fn note<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        path: Path,
        failed: [bool; 4],
    ) -> Result<bool, Error> {
        let at = 4 * path as u32;
        let parts = [B_IQKINF_FCOR, B_IQKINF_FFIN, B_IQKINF_FTX, B_IQKINF_F_RX];
        for (mask, failed) in parts.into_iter().zip(failed) {
            io.bb_put(R_IQKINF, mask << at, failed.into())?;
        }
        io.bb_put(R_IQKINF2, B_IQKINF2_KCNT, self.runs.into())?;
        let any = failed.contains(&true);
        self.failed = self.failed.wrapping_add(any.into());
        io.bb_put(R_IQKINF2, B_IQKINF2_FCNT << at, self.failed.into())?;
        Ok(any)
    }
}

const fn band(tuned: Tuned) -> usize {
    if tuned.is_two_four() {
        0
    } else {
        1
    }
}

fn send_clocks<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    clocks(io, [0x1F, 0x13], [0x0001, 0x0041])
}

fn hear_clocks<H: Bus>(io: &mut Io<H>, width: Width) -> Result<(), Error> {
    let wide = u32::from(width == Width::Mhz80);
    clocks(io, [0x0F, 0x03], [0xA001, 0xA041])?;
    io.bb_all(&[
        (R_P0_RXCK, B_P0_RXCK_VAL, 1 + wide),
        (R_P0_RXCK, B_P0_RXCK_ON, 1),
        (R_P1_RXCK, B_P1_RXCK_VAL, 1 + wide),
        (R_P1_RXCK, B_P1_RXCK_ON, 1),
        (R_UPD_CLK_ADC, B_UPD_CLK_ADC_ON, 1),
        (R_UPD_CLK_ADC, B_UPD_CLK_ADC_VAL, wide),
    ])
}

fn clocks<H: Bus>(io: &mut Io<H>, power: [u32; 2], clock: [u32; 2]) -> Result<(), Error> {
    io.bb_put(R_P0_NRBW, B_P0_NRBW_DBG, 1)?;
    io.bb_put(R_P1_DBGMOD, B_P1_DBGMOD_ON, 1)?;
    io.delay_us(1)?;
    io.bb_put(R_ANAPAR_PW15, B_ANAPAR_PW15, power[0])?;
    io.delay_us(1)?;
    io.bb_put(R_ANAPAR_PW15, B_ANAPAR_PW15, power[1])?;
    io.bb_put(R_ANAPAR, B_ANAPAR_15, clock[0])?;
    io.delay_us(1)?;
    io.bb_put(R_ANAPAR, B_ANAPAR_15, clock[1])
}

/// What leaks of the carrier: tried with three bias currents. Whether the coarse and the fine
/// routine failed the last time.
fn leak<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<[bool; 2], Error> {
    let mut failed = [true; 2];
    for bias in 1..=3 {
        for (reg, value) in [
            (RR_LUTWE, 0x2),
            (RR_LUTWA, (!tuned.is_two_four()).into()),
            (RR_LUTWD0, bias),
            (RR_LUTWE, 0),
        ] {
            io.rf_all(path, reg, value)?;
        }
        io.rf_put(path, RR_TXVBUF, RR_TXVBUF_DACEN, 1)?;
        send_with(io, path, tuned)?;
        failed = leak_once(io, path, tuned)?;
        if leak_is_small(io, path)? {
            break;
        }
    }
    Ok(failed)
}

fn send_with<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<(), Error> {
    let two_four: &[(u32, u32, u32)] = &[
        (RR_XALNA2, RR_XALNA2_SW2, 0),
        (RR_TXG1, RR_TXG1_ATT2, 0),
        (RR_TXG1, RR_TXG1_ATT1, 0),
        (RR_TXG2, RR_TXG2_ATT0, 1),
    ];
    let five: &[_] = &[(RR_XGLNA2, RR_XGLNA2_SW, 0), (RR_BIASA, RR_BIASA_A, 1)];
    let (first, table) = if tuned.is_two_four() { (two_four, 0) } else { (five, 0x80) };
    let then = [
        (RR_TXGA, RR_TXGA_LOK_EXT, 0),
        (RR_LUTWE, RR_LUTWE_LOK, 1),
        (RR_LUTWA, RR_LUTWA_M1, table),
        (RR_MOD, RR_MOD_IQK, 0x403E),
    ];
    for (reg, mask, value) in first.iter().chain(&then) {
        io.rf_put(path, *reg, *mask, *value)?;
    }
    io.delay_us(1)
}

fn leak_once<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<[bool; 2], Error> {
    const TONES: u32 = 0x021;
    io.bb_put(R_IQK_DIF4, B_IQK_DIF4_TXT, TONES)?;
    io.rf_put(path, RR_TXIG, RR_TXIG_GR0, 0)?;
    io.rf_put(path, RR_TXIG, RR_TXIG_GR1, if tuned.is_two_four() { 6 } else { 4 })?;
    let with = |io: &mut Io<H>, gain, tone, routine| {
        io.rf_put(path, RR_TXIG, RR_TXIG_TG, gain)?;
        io.bb_put(R_KIP_IQP + unit(path), ALL, tone)?;
        if matches!(routine, Routine::LeakFine) {
            io.bb_put(R_IQK_DIF4, B_IQK_DIF4_TXT, TONES)?;
        }
        run(io, path, routine)
    };
    let coarse = with(io, 0, 0x09, Routine::LeakCoarse)?;
    with(io, 0x12, 0x24, Routine::LeakBuffer)?;
    let fine = with(io, 0, 0x09, Routine::LeakFine)?;
    with(io, 0x12, 0x24, Routine::LeakBuffer)?;
    Ok([!coarse, !fine])
}

/// Neither correction is at the end of its range.
fn leak_is_small<H: Bus>(io: &mut Io<H>, path: Path) -> Result<bool, Error> {
    let core = io.rf_get(path, RR_TXMO, RF_ALL)?;
    let buffer = io.rf_get(path, RR_LOKVB, RF_ALL)?;
    let inside = |word, masks: [u32; 2], last| {
        masks.iter().all(|mask| (2..=last).contains(&field(*mask, word)))
    };
    Ok(inside(core, [RR_TXMO_COI, RR_TXMO_COQ], 0x1D)
        && inside(buffer, [RR_LOKVB_COI, RR_LOKVB_COQ], 0x3D))
}

/// What is sent; `true` = all groups are balanced.
fn send<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<bool, Error> {
    let with = &SENDS[band(tuned)];
    let mut good = true;
    for group in 0..GROUPS {
        io.rf_put(path, RR_TXIG, RR_TXIG_GR0, 0)?;
        io.rf_put(path, RR_TXIG, RR_TXIG_GR1, with.track[group])?;
        io.rf_put(path, RR_TXIG, RR_TXIG_TG, with.gain[group])?;
        let table = R_CFIR_LUT + unit(path);
        io.bb_all(&[
            (R_KIP_IQP + unit(path), ALL, with.tone[group]),
            (table, B_CFIR_LUT_SEL, 1),
            (table, B_CFIR_LUT_SET, 1),
            (table, B_CFIR_LUT_G2, 0),
            (table, B_CFIR_LUT_GP, group as u32),
            (R_NCTL_N1, B_NCTL_N1_CIP, 0),
        ])?;
        let this = run(io, path, Routine::Send(tuned.width()))?;
        io.bb_put(R_IQKINF, 1 << (8 + group + 4 * path), (!this).into())?;
        good &= this;
    }
    io.bb_put(R_IQK_RES + unit(path), B_IQK_RES_TXCFIR, if good { 5 } else { 0 })?;
    Ok(good)
}

fn hear_with<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<(), Error> {
    let band = if tuned.is_two_four() { RR_RXK_SEL2G } else { RR_RXK_SEL5G };
    io.rf_put(path, RR_MOD, RR_MOD_MASK, 0xC)?;
    io.rf_put(path, RR_RXK, band, 1)?;
    let channel = io.rf_get(path, RR_CFGCH, RF_ALL)?;
    io.rf_all(path, RR_RSV4, channel)
}

/// What is heard; `true` = all groups are balanced.
fn hear<H: Bus>(io: &mut Io<H>, path: Path, tuned: Tuned) -> Result<bool, Error> {
    let with = &HEARS[band(tuned)];
    let attenuators = if tuned.is_two_four() {
        [(RR_RXBB, RR_RXBB_C2G), (RR_RXBB, RR_RXBB_C1G)]
    } else {
        [(RR_RXA2, RR_RXA2_HATT), (RR_RXA2, RR_RXA2_CC2)]
    };
    let mut good = true;
    for group in 0..GROUPS {
        io.rf_put(path, RR_MOD, RR_MOD_RGM, with.gain[group])?;
        for ((reg, mask), value) in attenuators.into_iter().zip([with.outer, with.inner]) {
            io.rf_put(path, reg, mask, value[group])?;
        }
        let table = R_CFIR_LUT + unit(path);
        io.bb_all(&[
            (table, B_CFIR_LUT_SEL, 1),
            (table, B_CFIR_LUT_SET, 0),
            (table, B_CFIR_LUT_GP_V1, group as u32),
        ])?;
        let this = run(io, path, Routine::Hear(tuned.width()))?;
        io.bb_put(R_IQKINF, 1 << (16 + group + 4 * path), (!this).into())?;
        good &= this;
    }
    io.rf_put(path, RR_RXK, RR_RXK_SEL5G, 0)?;
    io.bb_put(R_IQK_RES + unit(path), B_IQK_RES_RXCFIR, if good { 5 } else { 0 })?;
    Ok(good)
}

/// Takes the filters into use and gives the calibration unit back.
fn finish<H: Bus>(io: &mut Io<H>, path: Path, sends: bool, hears: bool) -> Result<(), Error> {
    const TAKE: u32 = 0xE19;
    const WITHIN_US: u32 = 8_200;
    let filter = |good| if good { FOUND } else { FLAT };
    io.bb_put(R_TXIQC + unit(path), ALL, filter(sends))?;
    io.bb_put(R_RXIQC + unit(path), ALL, filter(hears))?;
    io.bb_put(R_NCTL_CFG, ALL, TAKE + place(0xF0, path as u32))?;
    io.bb_reached(UNIT_STATE, LOWEST_BYTE, OVER, WITHIN_US)?;
    io.delay_us(200)?;
    io.bb_all(&[
        (R_NCTL_N1, LOWEST_BYTE, 0),
        (R_NCTL_N1, B_NCTL_N1_CIP, 0),
        (R_NCTL_RPT, ALL, 0),
        (R_KIP_SYSCFG, ALL, 0x8000_0000),
        (R_CFIR_SYS, B_IQK_RES_K, 0),
        (R_IQRSN, B_IQRSN_K1, 0),
        (R_IQRSN, B_IQRSN_K2, 0),
    ])?;
    for (reg, mask, value) in [
        (RR_LUTWE, RR_LUTWE_LOK, 0),
        (RR_LUTWE, RR_LUTWE_LOK, 0),
        (RR_MOD, RR_MOD_MASK, RR_MOD_V_RX),
        (RR_RSV1, RR_RSV1_RST, 1),
        (RR_BBDC, RR_BBDC_SEL, 1),
    ] {
        io.rf_put(path, reg, mask, value)?;
    }
    Ok(())
}
