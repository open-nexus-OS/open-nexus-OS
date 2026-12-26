// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, one kind of packet)
//
// Derived from drivers/net/wireless/realtek/rtw89/rtw8852b_common.c at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! Packets the baseband makes up and sends itself, without the MAC: the power is measured with
//! them. They leave the antenna.

use super::super::access::{signed, Path, A, ALL};
use super::super::channel::Tuned;
use super::super::coex;
use super::super::factory::Factory;
use super::super::gain::Gain;
use super::super::regs::*;
use super::side;
use crate::bus::{Bus, Io};
use crate::Error;

const PACKETS: u32 = 100;
const PERIOD: u32 = 5_000;

/// The way of a frame through the radio, as it was before.
pub(super) struct Before {
    sends: u32,
    hears: u32,
    modes: [(u32, u32); 4],
    power: i32,
}

impl Before {
    pub(super) fn read<H: Bus>(io: &mut Io<H>) -> Result<Self, Error> {
        let sends = io.bb_get(R_TXPATH_SEL, B_TXPATH_SEL_MSK)?;
        let hears = io.bb_get(R_CHBW_MOD_V1, B_ANT_RX_SEG0)?;
        let mut modes =
            [R_P0_RFMODE, R_P0_RFMODE_FTM_RX, R_P1_RFMODE, R_P1_RFMODE_FTM_RX].map(|reg| (reg, 0));
        for (reg, value) in &mut modes {
            *value = io.bb(*reg)?;
        }
        let power = signed(io.bb_get(R_TXPWR, B_TXPWR_MSK)?, 9);
        Ok(Self { sends, hears, modes, power })
    }

    pub(super) fn put_back<H: Bus>(self, io: &mut Io<H>) -> Result<(), Error> {
        const BOTH: u32 = 3;
        io.bb_all(&[
            (R_TXPATH_SEL, B_TXPATH_SEL_MSK, self.sends),
            (R_TXNSS_MAP, B_TXNSS_MAP_MSK, if self.sends == BOTH { 4 } else { 0 }),
            (R_CHBW_MOD_V1, B_ANT_RX_SEG0, self.hears),
            (R_MAC_SEL, B_MAC_SEL_PWR_EN, 1),
        ])?;
        for (reg, value) in self.modes {
            io.bb_put(reg, ALL, value)?;
        }
        io.bb_all(&[
            (R_TXPWR, B_TXPWR_MSK, self.power as u32),
            // The MAC's packets again.
            (R_PMAC_GNT, B_PMAC_GNT_TXEN, 0),
            (R_PMAC_GNT, B_PMAC_GNT_RXEN, 0),
            (R_PMAC_RX_CFG1, B_PMAC_OPT1_MSK, 0),
            (R_PMAC_RXMOD, B_PMAC_RXMOD_MSK, 0),
            (R_MAC_SEL, B_MAC_SEL_DPD_EN, 0),
            (R_MAC_SEL, B_MAC_SEL_MOD, 0),
            (R_MAC_SEL, B_MAC_SEL_PWR_EN, 0),
        ])
    }
}

/// Sends on one path, at `power` quarters of a dBm. `first` = the radio is not set up for that path
/// yet.
pub(super) fn begin<H: Bus>(
    io: &mut Io<H>,
    gain: &Gain,
    factory: &Factory,
    tuned: Tuned,
    path: Path,
    first: bool,
    power: u32,
) -> Result<(), Error> {
    io.steps("test_packet")?;
    io.bb_put(R_MAC_SEL, B_MAC_SEL_MOD, 7)?;
    if first {
        let this = path as u32 + 1;
        io.bb_all(&[
            (R_TXPATH_SEL, B_TXPATH_SEL_MSK, this),
            (R_TXNSS_MAP, B_TXNSS_MAP_MSK, 0),
            (R_CHBW_MOD_V1, B_ANT_RX_SEG0, this),
            (R_FC0_BW_V1, B_ANT_RX_1RCCA_SEG0, this),
            (R_FC0_BW_V1, B_ANT_RX_1RCCA_SEG1, this),
            (R_RXHT_MCS_LIMIT, B_RXHT_MCS_LIMIT, 0),
            (R_RXVHT_MCS_LIMIT, B_RXVHT_MCS_LIMIT, 0),
            (R_RXHE, B_RXHE_USER_MAX, 4),
            (R_RXHE, B_RXHE_MAX_NSS, 0),
            (R_RXHE, B_RXHETB_MAX_NSS, 0),
        ])?;
    }
    gain.set_measured(io, factory, tuned.part())?;
    coex::share(io, first && path != A && tuned.is_two_four())?;
    let restart = if first && path == A { R_P0_TXPW_RSTB } else { R_P0_TXPW_RSTB + side(1) };
    io.bb_all(&[
        (restart, B_P0_TXPW_RSTB_MANON | B_P0_TXPW_RSTB_TSSI, 1),
        (restart, B_P0_TXPW_RSTB_MANON | B_P0_TXPW_RSTB_TSSI, 3),
        (R_MAC_SEL, B_MAC_SEL_PWR_EN, 1),
        (R_TXPWR, B_TXPWR_MSK, power),
        (R_PMAC_GNT, B_PMAC_GNT_TXEN, 1),
        (R_PMAC_GNT, B_PMAC_GNT_RXEN, 1),
        (R_PMAC_RX_CFG1, B_PMAC_OPT1_MSK, 0x3F),
        (R_RSTB_ASYNC, B_RSTB_ASYNC_ALL, 0),
        (R_PD_CTRL, B_PD_HIT_DIS, 1),
        (R_RXCCA, B_RXCCA_DIS, 1),
        (R_RSTB_ASYNC, B_RSTB_ASYNC_ALL, 1),
        (R_PMAC_TX_PRD, B_PMAC_PTX_EN, 1),
        (R_PMAC_TX_PRD, B_PMAC_TX_PRD_MSK, PERIOD),
        (R_PMAC_TX_CNT, B_PMAC_TX_CNT_MSK, PACKETS),
        (R_PMAC_TX_CTRL, B_PMAC_TXEN_DIS, 1),
        (R_PMAC_TX_CTRL, B_PMAC_TXEN_DIS, 0),
    ])
}

/// Sends no more, and hears again.
pub(super) fn end<H: Bus>(io: &mut Io<H>, tuned: Tuned) -> Result<(), Error> {
    io.bb_put(R_PMAC_TX_PRD, B_PMAC_PTX_EN, 0)?;
    io.bb_put(R_PD_CTRL, B_PD_HIT_DIS, 0)?;
    if tuned.is_two_four() {
        io.bb_clr(R_RXCCA, B_RXCCA_DIS)?;
    }
    Ok(())
}
