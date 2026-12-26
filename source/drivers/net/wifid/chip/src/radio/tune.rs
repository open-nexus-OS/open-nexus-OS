// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the widths this driver uses, a
// synthesizer that does not lock is reported)
//
// Derived from drivers/net/wireless/realtek/rtw89/{phy.c,mac.c,rtw8852b_common.c,rtw8852b_rfk.c} at
// commit ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! Setting a channel in the three parts that have to know it: the MAC, the baseband, the radio.

use super::access::{field, place, Path, A, B, PATHS};
use super::channel::{Tuned, Width};
use super::coex;
use super::factory::Factory;
use super::gain::Gain;
use super::regs::*;
use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::Error;

/// Looks at the synthesizer while it settles.
const SETTLE_LOOKS: u32 = 50;
const SETTLE_GAP_US: u32 = 20;

/// Which rates the MAC checks, and where in the span it sends 20 MHz.
pub(super) fn mac<H: Bus>(io: &mut Io<H>, tuned: Tuned) -> Result<(), Error> {
    let primary = tuned.place();
    let (width, parts) = match tuned.width() {
        Width::Mhz20 => (0, 0),
        Width::Mhz40 => (1, primary),
        // The 40 MHz the primary channel lies in: 9 above the middle, 10 below it.
        Width::Mhz80 => (2, primary | (10 - (primary & 1)) << 4),
    };
    io.mask32(WMAC_RFMOD, WMAC_RFMOD_MASK, width)?;
    io.wr32(TX_SUB_CARRIER_VALUE, parts)?;
    let without_oldest = CHECK_CCK_EN | RTS_LIMIT_IN_OFDM6;
    if tuned.is_two_four() {
        io.set32(TXRATE_CHK, BAND_MODE)?;
        io.clr32(TXRATE_CHK, without_oldest)
    } else {
        io.clr32(TXRATE_CHK, BAND_MODE)?;
        io.set32(TXRATE_CHK, without_oldest)
    }
}

/// How far a sender's clock may be off for the oldest rates, by channel.
const BARKER: [u32; 14] = [
    0x1CFEA, 0x1D0E1, 0x1D1D7, 0x1D2CD, 0x1D3C3, 0x1D4B9, 0x1D5B0, 0x1D6A6, 0x1D79C, 0x1D892,
    0x1D988, 0x1DA7F, 0x1DB75, 0x1DDC4,
];
const CCK: [u32; 14] = [
    0x27DE3, 0x27F35, 0x28088, 0x281DA, 0x2832D, 0x2847F, 0x285D2, 0x28724, 0x28877, 0x289C9,
    0x28B1C, 0x28C6E, 0x28DC1, 0x290ED,
];

/// The inverse of the middle's frequency, for the same correction.
const fn inverse(center: u8) -> u32 {
    match center {
        1 => 109,
        2..=6 => 108,
        7..=10 => 107,
        11..=14 => 106,
        36..=38 => 51,
        40..=58 => 50,
        60..=64 => 49,
        100..=102 => 48,
        104..=126 => 47,
        128..=151 => 46,
        _ => 45,
    }
}

/// The filter the oldest rates are sent through, for channel 14 and for the others.
const FILTER: [(u32, u32); 8] = [
    (R_TXFIR0, B_TXFIR_C01),
    (R_TXFIR2, B_TXFIR_C23),
    (R_TXFIR4, B_TXFIR_C45),
    (R_TXFIR6, B_TXFIR_C67),
    (R_TXFIR8, B_TXFIR_C89),
    (R_TXFIRA, B_TXFIR_CAB),
    (R_TXFIRC, B_TXFIR_CCD),
    (R_TXFIRE, B_TXFIR_CEF),
];
const FILTER_14: [u32; 8] =
    [0x3B13FF, 0x1C42DE, 0xFDB0AD, 0xF60F6E, 0xFD8F92, 0x02D011, 0x01C02C, 0xFFF00A];
const FILTER_ELSE: [u32; 8] =
    [0x3D23FF, 0x29B354, 0x0FC1C8, 0xFDB053, 0xF86F9A, 0xFAEF92, 0xFE5FCC, 0xFFDFF5];

/// The baseband's part. Its state is reset at the end.
pub(super) fn baseband<H: Bus>(
    io: &mut Io<H>,
    gain: &Gain,
    factory: &Factory,
    tuned: Tuned,
) -> Result<(), Error> {
    let two_four = tuned.is_two_four();
    if let Some(at) = tuned.primary().checked_sub(1).map(usize::from).filter(|at| *at < 14) {
        io.bb_put(R_RXSCOBC, B_RXSCOBC_TH, BARKER[at])?;
        io.bb_put(R_RXSCOCCK, B_RXSCOCCK_TH, CCK[at])?;
    }
    io.bb_all(&[
        (R_PATH0_BAND_SEL_V1, B_PATH0_BAND_SEL_MSK_V1, two_four.into()),
        (R_PATH1_BAND_SEL_V1, B_PATH1_BAND_SEL_MSK_V1, two_four.into()),
        (R_FC0_BW_V1, B_FC0_BW_INV, inverse(tuned.center())),
    ])?;
    let filter = if tuned.center() == 14 { FILTER_14 } else { FILTER_ELSE };
    for ((reg, mask), value) in FILTER.into_iter().zip(filter) {
        io.bb_put(reg, mask, value)?;
    }
    gain.set(io, factory, tuned)?;
    width(io, tuned)?;
    io.bb_put(R_UPD_CLK_ADC, B_ENABLE_CCK, two_four.into())?;
    io.bb_put(R_RXCCA, B_RXCCA_DIS, (!two_four).into())?;
    if !two_four {
        coex::not_at_five(io)?;
    }
    io.bb_put(R_MAC_PIN_SEL, B_CH_IDX_SEG0, tuned.report_index())?;
    edges(io, tuned)?;
    super::baseband::reset(io)
}

fn width<H: Bus>(io: &mut Io<H>, tuned: Tuned) -> Result<(), Error> {
    io.bb_all(&[
        (R_FC0_BW_V1, B_FC0_BW_SET, tuned.width() as u32),
        (R_CHBW_MOD_V1, B_CHBW_MOD_SBW, 0),
        (R_CHBW_MOD_V1, B_CHBW_MOD_PRICH, tuned.place()),
        (R_P0_RFMODE_ORI_RX, B_P0_RFMODE_ORI_RX_ALL, 0x333),
        (R_P1_RFMODE_ORI_RX, B_P1_RFMODE_ORI_RX_ALL, 0x333),
    ])?;
    if tuned.width() == Width::Mhz40 {
        // Where the oldest rates are: above the middle or below it.
        io.bb_put(R_RXSC, B_RXSC_EN, tuned.place() & 1)?;
    }
    // The converters' clocks.
    for (narrow, wide) in [(0xC0EC, 0xC0E4), (0xC1EC, 0xC1E4)] {
        io.bb_put(narrow, 0x6000, 0)?;
        io.bb_put(wide, 0x30, 2)?;
    }
    Ok(())
}

/// Leaves the outer 5 MHz of the span out when the primary channel lies at its edge.
fn edges<H: Bus>(io: &mut Io<H>, tuned: Tuned) -> Result<(), Error> {
    let low = match (tuned.width(), tuned.place()) {
        (Width::Mhz40, place) => Some(place == 2),
        (Width::Mhz80, place @ 3..=4) => Some(place == 4),
        _ => None,
    };
    let Some(low) = low else {
        return io.bb_all(&[
            (R_PATH0_5MDET_V1, B_PATH0_5MDET_EN, 0),
            (R_PATH1_5MDET_V1, B_PATH1_5MDET_EN, 0),
            (R_ASSIGN_SBD_OPT_V1, B_ASSIGN_SBD_OPT_EN_V1, 0),
        ]);
    };
    let (low, high) = (u32::from(low), u32::from(!low));
    io.bb_all(&[
        (R_PATH0_5MDET_V1, B_PATH0_5MDET_TH, 4),
        (R_PATH0_5MDET_V1, B_PATH0_5MDET_EN, 1),
        (R_PATH0_5MDET_V1, B_PATH0_5MDET_SB2, high),
        (R_PATH0_5MDET_V1, B_PATH0_5MDET_SB0, low),
        (R_PATH1_5MDET_V1, B_PATH1_5MDET_TH, 4),
        (R_PATH1_5MDET_V1, B_PATH1_5MDET_EN, 1),
        (R_PATH1_5MDET_V1, B_PATH1_5MDET_SB2, high),
        (R_PATH1_5MDET_V1, B_PATH1_5MDET_SB0, low),
        (R_ASSIGN_SBD_OPT_V1, B_ASSIGN_SBD_OPT_EN_V1, 1),
    ])
}

/// The channel's register exists twice: on the radio's die and near the baseband.
const CHANNEL: [u32; 2] = [RR_CFGCH, RR_CFGCH_V1];
/// Its bits that are set for neither a channel nor a width.
const NEITHER: u32 = RR_CFGCH_POW_LCK | RR_CFGCH_TRX_AH | RR_CFGCH_BCN;

/// The radio's part; `false` = the synthesizer does not hold the frequency.
pub(super) fn radio<H: Bus>(io: &mut Io<H>, tuned: Tuned) -> Result<bool, Error> {
    let five = u32::from(!tuned.is_two_four());
    let channel = place(RR_CFGCH_CH, tuned.center().into())
        | place(RR_CFGCH_BAND1, five)
        | place(RR_CFGCH_BAND0, five);
    let mut holds = true;
    for reg in CHANNEL {
        for path in PATHS {
            let kept = io.rf_get(path, reg, RF_BITS)?
                & !(RR_CFGCH_BAND1 | RR_CFGCH_BAND0 | RR_CFGCH_CH | NEITHER);
            let word = kept | channel | RR_CFGCH_BW2;
            if path == A && reg == RR_CFGCH {
                holds = synthesizer(io, word)?;
            } else {
                io.rf_all(path, reg, word)?;
            }
            // Counts the locks from here on.
            io.rf_put(path, RR_LCKST, RR_LCKST_BIN, 0)?;
            io.rf_put(path, RR_LCKST, RR_LCKST_BIN, 1)?;
        }
    }
    // Counted down: 20 MHz are 3.
    let width = 3 - tuned.width() as u32;
    for reg in CHANNEL {
        for path in PATHS {
            let kept = io.rf_get(path, reg, RF_BITS)? & !(RR_CFGCH_BW | NEITHER);
            io.rf_all(path, reg, kept | place(RR_CFGCH_BW, width) | RR_CFGCH_BW2)?;
        }
    }
    for path in [A, B] {
        low_pass(io, path, tuned.width())?;
    }
    Ok(holds)
}

const RF_BITS: u32 = super::access::RF_ALL;

/// The filter before the receiver's converter.
fn low_pass<H: Bus>(io: &mut Io<H>, path: Path, width: Width) -> Result<(), Error> {
    let value = match width {
        Width::Mhz20 => 0x1B,
        Width::Mhz40 => 0x13,
        Width::Mhz80 => 0x0B,
    };
    io.rf_put(path, RR_LUTWE2, RR_LUTWE2_RTXBW, 1)?;
    io.rf_put(path, RR_LUTWA, RR_LUTWA_M2, 0x12)?;
    io.rf_put(path, RR_LUTWD0, RR_LUTWD0_LB, value)?;
    io.rf_put(path, RR_LUTWE2, RR_LUTWE2_RTXBW, 0)
}

/// Sets the synthesizer both paths share; `false` = it does not hold the frequency.
fn synthesizer<H: Bus>(io: &mut Io<H>, word: u32) -> Result<bool, Error> {
    if !settle(io, word)? {
        return Ok(false);
    }
    // Three ways to help one that did not catch, each stronger than the one before.
    if !locked(io)? {
        for (mask, value) in
            [(RR_MMD_RST_EN, 1), (RR_MMD_RST_SYN, 0), (RR_MMD_RST_SYN, 1), (RR_MMD_RST_EN, 0)]
        {
            io.rf_put(A, RR_MMD, mask, value)?;
        }
    }
    io.delay_us(10)?;
    if !locked(io)? {
        set_again(io)?;
    }
    if !locked(io)? {
        for reg in [RR_POW, RR_SX] {
            let value = io.rf_get(A, reg, RF_BITS)?;
            io.rf_all(A, reg, value)?;
        }
        io.rf_put(A, RR_SYNLUT, RR_SYNLUT_MOD, 1)?;
        io.rf_put(A, RR_POW, RR_POW_SYN, 0)?;
        io.rf_put(A, RR_POW, RR_POW_SYN, 3)?;
        io.rf_put(A, RR_SYNLUT, RR_SYNLUT_MOD, 0)?;
        set_again(io)?;
        return locked(io);
    }
    Ok(true)
}

fn locked<H: Bus>(io: &mut Io<H>) -> Result<bool, Error> {
    Ok(io.rf_get(A, RR_SYNFB, RR_SYNFB_LK)? != 0)
}

fn set_again<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.rf_put(A, RR_LCK_TRG, RR_LCK_TRGSEL, 1)?;
    let word = io.rf_get(A, RR_CFGCH, RF_BITS)?;
    settle(io, word)?;
    io.rf_put(A, RR_LCK_TRG, RR_LCK_TRGSEL, 0)
}

/// Writes the channel and waits until the synthesizer is done with it.
fn settle<H: Bus>(io: &mut Io<H>, word: u32) -> Result<bool, Error> {
    let before = io.rf_get(A, RR_LDO, RF_BITS)?;
    io.rf_put(A, RR_LDO, RR_LDO_SEL, 1)?;
    io.rf_all(A, RR_CFGCH, word)?;
    let mut done = false;
    for _ in 0..SETTLE_LOOKS {
        done = field(RR_LPF_BUSY, io.rf_get(A, RR_LPF, RF_BITS)?) == 0;
        if done {
            break;
        }
        io.delay_us(SETTLE_GAP_US)?;
    }
    io.rf_all(A, RR_LDO, before)?;
    Ok(done)
}
