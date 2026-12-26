// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the antenna is this radio's alone)
//
// Derived from drivers/net/wireless/realtek/rtw89/{coex.c,mac.c,rtw8852b_common.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The other radio on the chip, the one for short distances. No driver runs it: the arbiter between
//! the two is set up as the source does, then the antenna is given to this radio alone.

use super::access::{Path, A, B};
use super::regs::*;
use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::Error;

const WAY_US: u32 = 50_000;

/// What the other radio may be doing while this one is switched off.
const LISTENS: u32 = 0;
const SENDS: u32 = 2;

/// Sets the arbiter up. `shared`: both radios have one antenna in common.
pub(super) fn begin<H: Bus>(io: &mut Io<H>, shared: bool) -> Result<(), Error> {
    io.set32(GPIO_MUXCFG, ENBT)?;
    io.set32(BTC_FUNC_EN, PTA_WL_TX_EN)?;
    io.set32(BT_COEX_CFG_2, GNT_BT_POLARITY)?;
    io.set32(CSR_MODE, STATIS_BT_EN | WL_ACT_MSK)?;
    io.set32(CSR_MODE, BT_CNT_RST)?;
    io.clr32(TRXPTCL_RESP_0, RSP_CHK_BTCCA)?;
    io.mask32(CCA_CFG_0, BTCCA_BRK_TXOP_EN, BTCCA_EN)?;

    ready(io)?;
    io.wr32(LTE_CTRL, LTE_READ | LTE_SW_CFG_2)?;
    let kept = io.rd32(LTE_RDATA)? & WL_RX_CTRL;
    lte_write(io, LTE_SW_CFG_2, kept)?;

    io.clr32(GPIO_MUXCFG, BTMODE_MASK)?;
    io.set32(TDMA_MODE, RTK_BT_ENABLE)?;
    io.mask32(BT_COEX_CFG_5, BT_RPT_SAMPLE_RATE_MASK, 5)?;
    // The signals between the two stay inside the chip.
    io.mask32(GPIO_MUXCFG, 1 << 10, 1 << 9)?;

    // Answers and beacons go before the other radio.
    io.set32(BTC_BT_COEX_MSK_TABLE, BTC_PRI_MASK_TX_RESP)?;
    io.set32(WL_PRI_MSK, PTA_WL_PRI_MASK_BCNQ)?;
    for path in [A, B] {
        io.rf_all(path, RR_WLSEL, 0)?;
    }
    let (listens, sends) =
        if shared { ([0x5FF; 2], [0x5FF, 0x55F]) } else { ([0x5DF; 2], [0x5FF; 2]) };
    for (doing, masks) in [(LISTENS, listens), (SENDS, sends)] {
        for path in [A, B] {
            mask(io, path, doing, masks[path])?;
        }
    }
    io.wr32(BTC_BREAK_TABLE, 0xF0FF_FFFF)?;
    io.set32(CSR_MODE, BT_CNT_RST | STATIS_BT_EN)
}

/// Which of the amplifiers stay on while the other radio is at something.
fn mask<H: Bus>(io: &mut Io<H>, path: Path, doing: u32, value: u32) -> Result<(), Error> {
    io.rf_all(path, RR_LUTWE, 0x2_0000)?;
    io.rf_all(path, RR_LUTWA, doing)?;
    io.rf_all(path, RR_LUTWD0, value)?;
    io.rf_all(path, RR_LUTWE, 0)
}

/// Gives the antenna to this radio, whatever the other one asks for.
pub(super) fn take_antenna<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    lte_write(io, LTE_SW_CFG_1, GRANT_THIS)?;
    io.set32(SYS_SDIO_CTRL, LTE_MUX_CTRL_PATH)?;
    io.mask32(BT_PLT, 0xFFFF, PLT_EN | RX_PLT_GNT_WL | TX_PLT_GNT_WL)
}

fn ready<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.wait32(LTE_CTRL, LTE_READY, LTE_READY, WAY_US)
}

/// Writes one of the arbiter's own registers.
fn lte_write<H: Bus>(io: &mut Io<H>, reg: u32, value: u32) -> Result<(), Error> {
    ready(io)?;
    io.wr32(LTE_WDATA, value)?;
    io.wr32(LTE_CTRL, LTE_WRITE | reg)
}

/// The receiver's gain with one antenna for two radios (`on`), or its own.
pub(super) fn share<H: Bus>(io: &mut Io<H>, on: bool) -> Result<(), Error> {
    let pick = |shared, own| if on { shared } else { own };
    io.bb_all(&[
        (R_PATH0_BT_SHARE_V1, B_PATH0_BT_SHARE_V1, pick(1, 0)),
        (R_PATH0_BTG_PATH_V1, B_PATH0_BTG_PATH_V1, 0),
        (R_PATH1_G_LNA6_OP1DB_V1, B_PATH1_G_LNA6_OP1DB_V1, pick(0x20, 0x1A)),
        (R_PATH1_G_TIA0_LNA6_OP1DB_V1, B_PATH1_G_TIA0_LNA6_OP1DB_V1, pick(0x30, 0x2A)),
        (R_PATH1_BT_SHARE_V1, B_PATH1_BT_SHARE_V1, pick(1, 0)),
        (R_PATH1_BTG_PATH_V1, B_PATH1_BTG_PATH_V1, pick(1, 0)),
        (R_PMAC_GNT, B_PMAC_GNT_P1, pick(0, 0xC)),
        (R_CHBW_MOD_V1, B_BT_SHARE, pick(1, 0)),
        (R_FC0_BW_V1, B_ANT_RX_BT_SEG0, pick(2, 0)),
        (R_BT_DYN_DC_EST_EN_V1, B_BT_DYN_DC_EST_EN_MSK, 1),
        (R_GNT_BT_WGT_EN, B_GNT_BT_WGT_EN, pick(1, 0)),
    ])
}

/// At 5 GHz nothing is shared.
pub(super) fn not_at_five<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.bb_all(&[
        (R_PATH0_BT_SHARE_V1, B_PATH0_BT_SHARE_V1, 0),
        (R_PATH0_BTG_PATH_V1, B_PATH0_BTG_PATH_V1, 0),
        (R_PATH1_BT_SHARE_V1, B_PATH1_BT_SHARE_V1, 0),
        (R_PATH1_BTG_PATH_V1, B_PATH1_BTG_PATH_V1, 0),
        (R_CHBW_MOD_V1, B_BT_SHARE, 0),
        (R_FC0_BW_V1, B_ANT_RX_BT_SEG0, 0),
        (R_BT_DYN_DC_EST_EN_V1, B_BT_DYN_DC_EST_EN_MSK, 0),
        (R_GNT_BT_WGT_EN, B_GNT_BT_WGT_EN, 0),
    ])
}
