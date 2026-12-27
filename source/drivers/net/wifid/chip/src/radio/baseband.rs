// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, one antenna set, no monitor mode, the
// values of a radio without a link)
//
// Derived from drivers/net/wireless/realtek/rtw89/{phy.c,mac.c,rtw8852b.c,rtw8852b_common.c} at
// commit ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The baseband from its reset to a receiver that listens: tables, what it measures by itself, what
//! it reports with a frame, both antennas.

use super::access::{field, place, A, ALL, B, PATHS};
use super::factory::Factory;
use super::regs::*;
use super::tables::{Board, Rows};
use crate::bus::{Bus, Io};
use crate::power::{self, xtal};
use crate::regs::*;
use crate::{mac, Error};

/// A register the calibration unit answers in once its clock runs, and the answer.
const UNIT_RUNS: u32 = 4;
const UNIT_LOOK_US: u32 = 10;
const UNIT_LOOKS: u32 = 100;

/// Switches the radio off and on again: what an earlier user left is gone.
pub(super) fn restart<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.clr32(WLRF_CTRL, AFC_AFEDIG)?;
    io.mask8(SYS_FUNC_EN, FEN_BB_GLB_RSTN | FEN_BBRSTB, 0)?;
    for side in [xtal::WL_RFC_S0, xtal::WL_RFC_S1] {
        let value = power::xtal_read(io, side)?;
        power::xtal_write(io, side, 0xFF, u32::from(value) & !xtal::RF_EN)?;
    }
    mac::radio_side(io)
}

/// Writes the baseband's table and what its transmit power unit starts from.
pub(super) fn load<H: Bus>(io: &mut Io<H>, board: Board) -> Result<(), Error> {
    io.load_baseband(Rows::baseband(), board)?;
    io.wr32(PWR_UL_CTRL2, 0x0776_3333)?;
    io.wr32(PWR_COEXT_CTRL, 0x01EB_F000)?;
    io.wr32(PWR_UL_CTRL0, 0x0002_F8FF)?;
    // An answer an access point asks for: with one antenna at the power it names, with two 3 less.
    io.set32(PWR_UL_TB_CTRL, PWR_UL_TB_CTRL_EN)?;
    io.mask32(PWR_UL_TB_1T, PWR_UL_TB_MASK, 0)?;
    io.mask32(PWR_UL_TB_2T, PWR_UL_TB_MASK, -3i32 as u32 & PWR_UL_TB_MASK)?;
    hold_power(io, true)?;
    reset(io)?;
    hold_power(io, false)
}

/// Holds the transmit power where it is, or lets it follow its measurement.
pub(super) fn hold_power<H: Bus>(io: &mut Io<H>, hold: bool) -> Result<(), Error> {
    let hold = u32::from(hold);
    io.bb_all(&[
        (R_P0_TXPW_RSTB, B_P0_TXPW_RSTB_MANON, hold),
        (R_P0_TSSI_TRK, B_P0_TSSI_TRK_EN, hold),
        (R_P1_TXPW_RSTB, B_P1_TXPW_RSTB_MANON, hold),
        (R_P1_TSSI_TRK, B_P1_TSSI_TRK_EN, hold),
    ])
}

/// Keeps the baseband from writing to the radio by itself.
fn quiet<H: Bus>(io: &mut Io<H>, on: bool) -> Result<(), Error> {
    let value = if on { 7 } else { 0 };
    io.bb_put(R_S0_HW_SI_DIS, B_S0_HW_SI_DIS_W_R_TRIG, value)?;
    io.bb_put(R_S1_HW_SI_DIS, B_S1_HW_SI_DIS_W_R_TRIG, value)
}

/// Resets the baseband's state, not its registers.
pub(super) fn reset<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    quiet(io, true)?;
    io.delay_us(1)?;
    io.bb_put(R_RSTB_ASYNC, B_RSTB_ASYNC_ALL, 1)?;
    io.bb_put(R_RSTB_ASYNC, B_RSTB_ASYNC_ALL, 0)?;
    quiet(io, false)?;
    io.bb_put(R_RSTB_ASYNC, B_RSTB_ASYNC_ALL, 1)
}

/// Stops the receiver, for a change of the channel.
pub(super) fn stop<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    hold_power(io, true)?;
    io.bb_put(R_ADC_FIFO, B_ADC_FIFO_RST, 0xF)?;
    io.delay_us(40)?;
    io.bb_put(R_RXCCA, B_RXCCA_DIS, 1)?;
    io.bb_put(R_PD_CTRL, B_PD_HIT_DIS, 1)?;
    quiet(io, true)?;
    io.delay_us(1)?;
    io.bb_put(R_RSTB_ASYNC, B_RSTB_ASYNC_ALL, 0)
}

/// Lets it listen again; the oldest rates exist at 2.4 GHz alone.
pub(super) fn go<H: Bus>(io: &mut Io<H>, two_four: bool) -> Result<(), Error> {
    io.bb_put(R_ADC_FIFO, B_ADC_FIFO_RST, 0)?;
    hold_power(io, false)?;
    quiet(io, false)?;
    io.bb_put(R_RSTB_ASYNC, B_RSTB_ASYNC_ALL, 1)?;
    if two_four {
        io.bb_put(R_RXCCA, B_RXCCA_DIS, 0)?;
    }
    io.bb_put(R_PD_CTRL, B_PD_HIT_DIS, 0)
}

/// What the baseband does by itself while it runs.
pub(super) fn begin<H: Bus>(io: &mut Io<H>, factory: &Factory) -> Result<(), Error> {
    io.bb_clr(R_P0_EN_SOUND_WO_NDP, B_P0_EN_SOUND_WO_NDP)?;
    io.bb_clr(R_P1_EN_SOUND_WO_NDP, B_P1_EN_SOUND_WO_NDP)?;
    // No station has a limit of its own.
    for reg in (PWR_MACID_LMT_TABLE0..=PWR_MACID_LMT_TABLE127).step_by(4) {
        io.wr32(reg, 0)?;
    }
    medium_use(io)?;
    reports(io)?;
    thresholds(io)?;
    crystal(io, factory.crystal)?;
    io.bb_put(R_TX_COLLISION_T2R_ST, B_TX_COLLISION_T2R_ST_M, 0x29)
}

/// How long the medium is idle and how often: counted in four spans.
fn medium_use<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.bb_all(&[
        (R_CCX, B_CCX_EN_MSK, 1),
        (R_CCX, B_CCX_TRIG_OPT_MSK, 1),
        (R_CCX, B_MEASUREMENT_TRIG_MSK, 1),
        (R_CCX, B_CCX_EDCCA_OPT_MSK, 0),
        (R_IFS_T1, B_IFS_T1_TH_LOW_MSK, 0),
        (R_IFS_T2, B_IFS_T2_TH_LOW_MSK, 3),
        (R_IFS_T3, B_IFS_T3_TH_LOW_MSK, 9),
        (R_IFS_T4, B_IFS_T4_TH_LOW_MSK, 33),
        (R_IFS_T1, B_IFS_T1_TH_HIGH_MSK, 2),
        (R_IFS_T2, B_IFS_T2_TH_HIGH_MSK, 8),
        (R_IFS_T3, B_IFS_T3_TH_HIGH_MSK, 32),
        (R_IFS_T4, B_IFS_T4_TH_HIGH_MSK, 128),
        (R_IFS_COUNTER, B_IFS_COLLECT_EN, 1),
        (R_IFS_T1, B_IFS_T1_EN_MSK, 1),
        (R_IFS_T2, B_IFS_T2_EN_MSK, 1),
        (R_IFS_T3, B_IFS_T3_EN_MSK, 1),
        (R_IFS_T4, B_IFS_T4_EN_MSK, 1),
    ])
}

/// What is reported with a frame, by the kind of frame. Each bit is a part of the report.
fn reports<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    const OFDM: u32 = 1 << 1;
    const PATHS_MORE: u32 = 0b1111 << 4;
    const FOR_SEVERAL: u32 = 1 << 13;
    const USER: u32 = 1 << 20;
    io.bb_set(R_PLCP_HISTOGRAM, B_STS_DIS_TRIG_BY_FAIL)?;
    io.bb_set(R_PLCP_HISTOGRAM, B_STS_DIS_TRIG_BY_BRK)?;
    // The kinds in the registers' order: six of frames that broke off, two for several stations,
    // another one that broke off, an answer an access point asked for, then the oldest rates, the
    // old ones, HT, VHT, HE.
    let kinds = [
        (0, 0),
        (0, 0),
        (0, 0),
        (0, 0),
        (0, 0),
        (0, 0),
        (0, FOR_SEVERAL),
        (0, FOR_SEVERAL),
        (0, 0),
        (0, FOR_SEVERAL | OFDM),
        (PATHS_MORE, OFDM),
        (PATHS_MORE, 0),
        (PATHS_MORE, USER),
        (PATHS_MORE, USER),
        (PATHS_MORE, USER),
    ];
    for (reg, (without, with)) in (R_PHY_STS_BITMAP_ADDR_START..).step_by(4).zip(kinds) {
        let value = io.bb(reg)?;
        io.bb_put(reg, ALL, value & !without | with)?;
    }
    Ok(())
}

/// The weakest signal the receiver takes for a frame: as weak as it can hear, without a link.
fn thresholds<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.bb_all(&[
        (R_SEG0R_PD_V1, B_SEG0R_PD_LOWER_BOUND_MSK, 0),
        (R_SEG0R_PD_V1, B_SEG0R_PD_SPATIAL_REUSE_EN_MSK_V1, 0),
        (R_BMODE_PDTH_EN_V1, B_BMODE_PDTH_LIMIT_EN_MSK_V1, 0),
        (R_BMODE_PDTH_V1, B_BMODE_PDTH_LOWER_BOUND_MSK_V1, 0x80),
        (R_PATH0_P20_FOLLOW_BY_PAGCUGC_V2, B_PATH0_P20_FOLLOW_BY_PAGCUGC_EN_MSK, 0),
        (R_PATH0_S20_FOLLOW_BY_PAGCUGC_V2, B_PATH0_S20_FOLLOW_BY_PAGCUGC_EN_MSK, 0),
        (R_PATH1_P20_FOLLOW_BY_PAGCUGC_V2, B_PATH1_P20_FOLLOW_BY_PAGCUGC_EN_MSK, 0),
        (R_PATH1_S20_FOLLOW_BY_PAGCUGC_V2, B_PATH1_S20_FOLLOW_BY_PAGCUGC_EN_MSK, 0),
    ])
}

/// The crystal's load as the factory found it, and the correction of what remains.
fn crystal<H: Bus>(io: &mut Io<H>, load: u8) -> Result<(), Error> {
    for side in [xtal::SC_XO, xtal::SC_XI] {
        power::xtal_write(io, side, 0xFF, u32::from(load & 0x7F))?;
    }
    io.bb_put(R_DCFO_OPT, B_DCFO_OPT_EN, 1)?;
    io.bb_put(R_DCFO_WEIGHT, B_DCFO_WEIGHT_MSK, 8)?;
    io.mask32(PWR_UL_CTRL2, PWR_UL_CFO_MASK, 6)
}

/// Starts the unit the calibration runs on.
pub(super) fn calibration_unit<H: Bus>(io: &mut Io<H>, board: Board) -> Result<(), Error> {
    io.bb_set(R_IOQ_IQK_DPK, 3)?;
    io.bb_set(R_GNT_BT_WGT_EN, 1)?;
    io.bb_set(R_P0_PATH_RST, 1 << 27)?;
    io.bb_set(R_P1_PATH_RST, 1 << 27)?;
    io.bb_set(R_IOQ_IQK_DPK, 2)?;
    io.bb_put(R_NCTL_CFG, ALL, 8)?;
    // It answers with what was written to it, and a write before its clock runs is lost.
    for _ in 0..UNIT_LOOKS {
        io.bb_put(R_NCTL_RW, ALL, UNIT_RUNS)?;
        if io.bb_reached(R_NCTL_RW, ALL, UNIT_RUNS, UNIT_LOOK_US)? {
            return io.load_baseband(Rows::calibration(), board);
        }
    }
    Err(Error::Radio(super::Unit::Calibration))
}

/// The transmit power's zero.
pub(super) fn power_zero<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    /// The measured power's code at 16 dBm, and the sender's own at 0 dB.
    const MEASURED_16_DBM: u32 = 0x12C;
    const SENDER_0_DB: u32 = 0x27;
    let word = place(B_DPD_TSSI_CW, MEASURED_16_DBM - (16 << 3))
        | place(B_DPD_PWR_CW, SENDER_0_DB << 3)
        | place(B_DPD_REF, 0);
    let mask = B_DPD_TSSI_CW | B_DPD_PWR_CW | B_DPD_REF;
    io.mask32(PWR_RATE_CTRL, PWR_REF, 0)?;
    // The new rates of both paths, then the oldest.
    for reg in [0x5804, 0x7804, 0x5808, 0x7808] {
        io.bb_put(reg, mask, field(mask, word))?;
    }
    Ok(())
}

/// The factory's trims of the thermometers and of the amplifiers' bias.
pub(super) fn trims<H: Bus>(io: &mut Io<H>, factory: &Factory) -> Result<(), Error> {
    if let Some(thermal) = factory.thermal_trim {
        for path in PATHS {
            // A sign in its lowest bit.
            let raw = u32::from(thermal[path]);
            io.rf_put(path, RR_TM2, RR_TM2_OFF, (raw & 1) << 3 | (raw & 0x1F) >> 1)?;
        }
    }
    if let Some(bias) = factory.bias_trim {
        for path in PATHS {
            let raw = u32::from(bias[path]);
            io.rf_put(path, RR_BIASA, RR_BIASA_TXG, raw & 0xF)?;
            io.rf_put(path, RR_BIASA, RR_BIASA_TXA, raw >> 4)?;
        }
    }
    Ok(())
}

/// Both antennas receive.
pub(super) fn both_antennas<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.bb_all(&[
        (R_CHBW_MOD_V1, B_ANT_RX_SEG0, 3),
        (R_FC0_BW_V1, B_ANT_RX_1RCCA_SEG0, 3),
        (R_FC0_BW_V1, B_ANT_RX_1RCCA_SEG1, 3),
        (R_RXHT_MCS_LIMIT, B_RXHT_MCS_LIMIT, 1),
        (R_RXVHT_MCS_LIMIT, B_RXVHT_MCS_LIMIT, 1),
        (R_RXHE, B_RXHE_USER_MAX, 4),
        (R_RXHE, B_RXHE_MAX_NSS, 1),
        (R_RXHE, B_RXHETB_MAX_NSS, 1),
    ])
}

/// The switches between sending and receiving, for both paths.
pub(super) fn switches<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    let restart = B_P1_TXPW_RSTB_MANON | B_P1_TXPW_RSTB_TSSI;
    io.bb_all(&[
        (R_P1_TXPW_RSTB, restart, 1),
        (R_P1_TXPW_RSTB, restart, 3),
        (R_P0_RFMODE, B_P0_RFMODE_ORI_TXRX_FTM_TX, 0x123_3312),
        (R_P0_RFMODE_FTM_RX, B_P0_RFMODE_FTM_RX, 0x333),
        (R_P1_RFMODE, B_P1_RFMODE_ORI_TXRX_FTM_TX, 0x123_3312),
        (R_P1_RFMODE_FTM_RX, B_P1_RFMODE_FTM_RX, 0x333),
        (R_MAC_SEL, B_MAC_SEL_MOD, 0),
    ])
}

/// What the chip gives the host with every frame it heard.
pub(super) fn frame_reports<H: Bus>(io: &mut Io<H>, on: bool) -> Result<(), Error> {
    if !on {
        return io.clr32(PPDU_STAT, PPDU_STAT_RPT_EN);
    }
    let parts = PPDU_STAT_RPT_EN
        | APP_MAC_INFO_RPT
        | APP_PLCP_HDR_RPT
        | PPDU_STAT_RPT_A1M
        | PPDU_STAT_RPT_CRC32;
    io.wr32(PPDU_STAT, parts)?;
    io.mask32(HW_RPT_FWD, FWD_PPDU_STAT_MASK, FWD_TO_HOST)
}

/// The radio's thermometers. That both answer shows that the analogue part runs.
pub(super) fn thermometers<H: Bus>(io: &mut Io<H>) -> Result<[u8; 2], Error> {
    let mut read = [0; 2];
    for path in [A, B] {
        for on in [1, 0, 1] {
            io.rf_put(path, RR_TM, RR_TM_TRI, on)?;
        }
        io.delay_us(200)?;
        read[path] = io.rf_get(path, RR_TM, RR_TM_VAL)? as u8;
    }
    Ok(read)
}
