// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust; the order and the values recorded on
// the board where they differ, each named below)
//
// Derived from drivers/net/wireless/realtek/rtw89/{mac.c,rtw8852b.c,rtw8852b_common.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The MAC of a chip whose firmware runs: its units on, its memory shared out for operation, what
//! the air side does by itself (when it may send, what it answers, what it lets through), and
//! which of its errors the firmware hears of. No radio, no channel: nothing is sent from here.
//!
//! Beside the source, as recorded on this chip: protected management frames are decrypted by the
//! chip, the answers' check of the medium stays on, control frames are not handed to the host, the
//! rates of its answers, and the error masks. Registers the source has no name for are named by
//! their address.

use crate::bus::{Bus, Io};
use crate::power::{xtal, xtal_write};
use crate::regs::*;
use crate::{buffers, Error};

/// How long a unit may take to say it is ready.
const UNIT_US: u32 = 2_000;

/// Sets the MAC up for operation.
pub fn setup<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    radio_side(io)?;
    units(io)?;
    buffers::split(io, &buffers::RUNNING)?;
    buffers::flow_control(io)?;
    station_scheduler(io)?;
    frames_and_ciphers(io)?;
    medium(io)?;
    filters(io)?;
    answers(io)?;
    aggregates(io)?;
    errors(io)?;
    reports(io)
}

/// The baseband out of its reset and the converters' supply, so the MAC's clocks run.
pub(crate) fn radio_side<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.mask8(SYS_FUNC_EN, 0, FEN_BB_GLB_RSTN | FEN_BBRSTB)?;
    io.mask32(SPS_DIG_ON_CTRL0, REG_ZCDC_H_MASK, 1 << 17)?;
    io.set32(WLRF_CTRL, AFC_AFEDIG)?;
    io.clr32(WLRF_CTRL, AFC_AFEDIG)?;
    io.set32(WLRF_CTRL, AFC_AFEDIG)?;
    for path in [xtal::WL_RFC_S0, xtal::WL_RFC_S1] {
        xtal_write(io, path, 0xFF, 0xC7)?;
    }
    io.wr8(PHYREG_SET, PHYREG_SET_XYN_CYCLE)
}

fn units<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.wr32(DMAC_FUNC_EN, DMAC_FUNC_RUNNING)?;
    io.wr32(DMAC_CLK_EN, DMAC_CLK_RUNNING)?;
    io.set32(CMAC_CLK_EN, CMAC_CLK_ALL)?;
    io.set32(CMAC_FUNC_EN, CMAC_FUNC_ALL | CMAC_CRPRT)?;
    io.set32(SPS_DIG_ON_CTRL0, OCP_L1_MASK)
}

fn station_scheduler<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.mask8(SS_CTRL, 0, SS_EN as u8)?;
    io.wait32(SS_CTRL, SS_INIT_DONE, SS_INIT_DONE, UNIT_US)?;
    io.set32(SS_CTRL, SS_WARM_INIT_FLG)?;
    io.clr32(SS_CTRL, SS_NONEMPTY_SS2FINFO_EN)
}

fn frames_and_ciphers<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.wr32(ACTION_FWD0, 0x02A9_5A95)?;
    io.wr32(TF_FWD, 0x0000_AA55)?;
    io.set32(MPDU_PROC, APPEND_FCS | A_ICV_ERR)?;
    io.wr32(CUT_AMSDU_CTRL, 0x010E_05F0)?;
    io.mask32(SEC_ENG_CTRL, TX_PARTIAL_MODE, SEC_CLOCKS | SEC_TX_ENC | SEC_RX_DEC | SEC_GROUP)?;
    io.set32(SEC_MPDU_PROC, APPEND_ICV | APPEND_MIC)
}

/// When a transmit may begin, and what it listens to before.
fn medium<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.mask32(PREBKF_CFG_1, SIFS_MACTXEN_T1_MASK, 0x47)?;
    io.set32(SCH_EXT_CTRL, PORT_RST_TSF_ADV)?;
    io.clr32(CCA_CFG_0, BTCCA_EN)?;
    io.wr16(SCHEDULER_C326, 0x3219)?;
    // The addresses the chip answers to: empty.
    io.mask32(ADDR_CAM_CTRL, ADDR_CAM_RANGE_MASK, 0x7F << 16 | ADDR_CAM_CLR | ADDR_CAM_EN)?;
    io.wait32(ADDR_CAM_CTRL, ADDR_CAM_CLR, 0, UNIT_US)?;
    io.mask32(CCA_CONTROL, CCA_NOT_CHECKED, CCA_CHECKED)?;
    io.set32(RSP_CHK_SIG, RSP_CHK_NAV)?;
    io.set32(TRXPTCL_RESP_0, RSP_CHK_CCA)?;
    // 25 ms at most for what a foreign frame reserves.
    io.mask32(WMAC_NAV_CTL, WMAC_NAV_UPPER_MASK, WMAC_NAV_ON | 0xC4 << 8)?;
    // Nobody sends over another network's frames.
    io.mask8(RX_SR_CTRL, 0b11, 0)?;
    io.mask8(BSSID_SRC_CTRL, 0, PLCP_SRC_EN)
}

/// Management and data frames to the host, control frames not.
fn filters<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.wr32(MGNT_FLTR, TO_HOST)?;
    io.wr32(DATA_FLTR, TO_HOST)?;
    io.wr32(CTRL_FLTR, 0)?;
    io.wr32(RX_FLTR_OPT, RX_FILTER)?;
    io.wr16(PLCP_HDR_FLTR, PLCP_CHECKS)
}

/// What the air side answers by itself, and how fast.
fn answers<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.clr32(MAC_LOOPBACK, MACLBK_EN)?;
    io.mask32(TCR0, TCR_UDF_THSD_MASK, 6 << 16)?;
    io.mask32(TXD_FIFO_CTRL, TXDFIFO_THRE_MASK, 0x77 << 8)?;
    io.set32(PROTOCOL_C60C, 1)?;
    io.mask32(TRXPTCL_RESP_0, WMAC_SPEC_SIFS_MASK, 0x11 << 8 | 0x0A)?;
    io.set32(RXTRIG_TEST_USER_2, RXTRIG_FCSCHK_EN)?;
    io.wr32(TRXPTCL_RRSR_CTL_0, 0x0101_1004)?;
    io.wr32(TRXPTCL_CC0C, 0x15)?;
    // The memory of block acknowledgements: empty.
    io.mask32(RESPBA_CAM_CTRL, BACAM_RST_MASK, BACAM_RST_ALL)?;
    io.wait32(RESPBA_CAM_CTRL, BACAM_RST_MASK, 0, UNIT_US)?;
    io.mask8(RESPBA_CAM_CTRL, 0, SSN_SEL)?;
    io.mask16(DLK_PROTECT_CTL, RX_DLK_TIME_MASK, 32 << 8 | 15 << 4 | RX_DLK_RST_EN)?;
    io.mask8(RCR, CH_EN_MASK, 1)?;
    io.clr32(TX_SUB_CARRIER_VALUE, TXSC_MASK)?;
    io.mask32(PTCL_RRSR1, RRSR_RATE_EN_MASK, RRSR_OFDM_CCK_EN << 8)
}

fn aggregates<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.mask8(PTCL_COMMON_SETTING_0, PTCL_TRIGGER_SS_MASK, CMAC_TX_MODES)?;
    io.mask8(PTCLRPT_FULL_HDL, SPE_RPT_PATH_MASK, FWD_TO_WLCPU << 4)?;
    io.mask8(PROTOCOL_C604, 1 << 1, 0)?;
    io.mask32(AMPDU_AGG_LIMIT, AMPDU_MAX_TIME_MASK, 0xA3 << 24)?;
    io.mask32(AGG_LEN_VHT_0, AMPDU_MAX_LEN_VHT_MASK, 0x3_FF80)?;
    // The longest frame that goes without asking the medium first.
    io.wr16(AGG_LEN_HT_0, 0x02FF)?;
    io.mask8(RXDMA_CTRL_0, RX_FULL_MODE, 0)
}

fn errors<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    ERROR_MASKS.into_iter().try_for_each(|(reg, mask)| io.wr32(reg, mask))
}

/// What became of a transmit: gathered for the firmware, handed to the host in one piece.
fn reports<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.mask32(WDRLS_CFG, WDRLS_MODE_MASK, RPR_MODE_STF)?;
    io.clr32(RLSRPT0_CFG0, RLSRPT0_FLTR_MAP_MASK)?;
    io.mask32(RLSRPT0_CFG1, RLSRPT0_AGG_MASK, 255 << 16 | 121)?;
    io.wr32(RXDMA_SETTING, 1)?;
    io.wr32(DISPATCHER_8814, 0)?;
    io.wr32(DISPATCHER_8918, 1)
}
