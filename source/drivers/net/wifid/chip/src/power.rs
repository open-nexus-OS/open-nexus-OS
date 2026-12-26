// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust; the order and the values recorded on
// the board's SDIO bus where they differ, each named below)
//
// Derived from drivers/net/wireless/realtek/rtw89/{rtw8852b.c,mac.c,mac.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! From a chip its host just reset to one whose registers answer at their own addresses.
//!
//! Beside the source, as recorded on this bus: the wake pin's power-down stays armed
//! (`APDM_HPDN`), the analogue supply's step (`0x0228`) is not written, a leftover `EN_WLON` is
//! cleared first and the bus interface's interrupts are off until somebody listens.

use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::{Error, Identity};

/// The bus interface's interrupt mask.
pub(crate) const LOCAL_INT_MASK: u32 = 0x1100;

/// The crystal's side of the chip, reached through one register.
pub(crate) mod xtal {
    pub const WL_RFC_S0: u32 = 0x80;
    pub const WL_RFC_S1: u32 = 0x81;
    pub const ANAPAR_WL: u32 = 0x90;
    pub const SRAM2RFC: u32 = 1 << 7;
    pub const GND_SHDN_WL: u32 = 1 << 6;
    pub const SHDN_WL: u32 = 1 << 5;
    pub const RFC2RF: u32 = 1 << 4;
    pub const OFF_EI: u32 = 1 << 3;
    pub const OFF_WEI: u32 = 1 << 2;
    pub const PON_EI: u32 = 1 << 1;
    pub const PON_WEI: u32 = 1 << 0;
    pub const SRAM_CTRL: u32 = 0xA1;
    pub const SRAM_DIS: u32 = 1 << 1;
    pub const XMD_2: u32 = 0x24;
    pub const LDO_LPS: u32 = 0x70;
    pub const XMD_4: u32 = 0x26;
    pub const LPS_CAP: u32 = 0x0F;
    /// The crystal's load, on both of its sides.
    pub const SC_XI: u32 = 0x04;
    pub const SC_XO: u32 = 0x05;
    /// The radio's enable in [`WL_RFC_S0`] and [`WL_RFC_S1`].
    pub const RF_EN: u32 = 0b111;
}

/// Reads the cut; refuses a chip that was not reset.
pub fn identify<B: Bus>(io: &mut Io<B>) -> Result<Identity, Error> {
    let cut = io.rd8(SYS_CFG1 + 1)? >> 4;
    if io.rd32(IC_PWR_STATE)? & WLMAC_PWR_STE_MASK != 0 {
        return Err(Error::StillOn);
    }
    Ok(Identity { cut })
}

/// Writes `value` into the bits `mask` of a register on the crystal's side.
pub(crate) fn xtal_write<B: Bus>(
    io: &mut Io<B>,
    offset: u32,
    mask: u32,
    value: u32,
) -> Result<(), Error> {
    let command = WL_XTAL_SI_CMD_POLL | mask << 16 | value << 8 | offset;
    io.wr32(WLAN_XTAL_SI_CTRL, command)?;
    io.wait32(WLAN_XTAL_SI_CTRL, WL_XTAL_SI_CMD_POLL, 0, 50_000)
}

/// Reads a register on the crystal's side.
pub(crate) fn xtal_read<B: Bus>(io: &mut Io<B>, offset: u32) -> Result<u8, Error> {
    io.wr32(WLAN_XTAL_SI_CTRL, WL_XTAL_SI_CMD_POLL | XTAL_SI_READ | offset)?;
    io.wait32(WLAN_XTAL_SI_CTRL, WL_XTAL_SI_CMD_POLL, 0, 50_000)?;
    Ok(io.rd32(WLAN_XTAL_SI_CTRL)?.to_le_bytes()[1])
}

/// Switches the MAC's power on.
pub fn on<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    for byte in 0..4 {
        io.local8(LOCAL_INT_MASK + byte, 0)?;
    }
    io.clr32(SYS_PW_CTRL, EN_WLON)?;
    io.clr32(SYS_PW_CTRL, AFSM_WLSUS_EN | AFSM_PCIE_SUS_EN)?;
    io.set32(SYS_PW_CTRL, DIS_WLBT_PDNSUSEN_SOPC)?;
    io.set32(WLLPS_CTRL, DIS_WLBT_LPSEN_LOPC)?;
    io.clr32(SYS_PW_CTRL, APFM_SWLPS)?;
    io.wait32(SYS_PW_CTRL, RDY_SYSPWR, RDY_SYSPWR, 20_000)?;

    io.set32(AFE_LDO_CTRL, AON_OFF_PC_EN)?;
    io.wait32(AFE_LDO_CTRL, AON_OFF_PC_EN, AON_OFF_PC_EN, 20_000)?;
    io.mask32(SPS_DIG_OFF_CTRL0, C3_L1_MASK | C1_L1_MASK, 3 << 4 | 1)?;

    io.set32(SYS_PW_CTRL, EN_WLON)?;
    io.set32(SYS_PW_CTRL, APFN_ONMAC)?;
    io.wait32(SYS_PW_CTRL, APFN_ONMAC, 0, 20_000)?;

    let platform = PLATFORM_EN as u8;
    for on in [platform, 0, platform, 0, platform] {
        io.mask8(PLATFORM_ENABLE, platform, on)?;
    }

    radio_supply(io)?;
    identity_store_supply(io)?;

    io.set32(DMAC_FUNC_EN, DMAC_FUNC_ALL)?;
    io.set32(CMAC_FUNC_EN, CMAC_FUNC_ALL)?;
    io.mask32(EECS_EESK_FUNC_SEL, PINMUX_EESK_FUNC_SEL_MASK, PINMUX_EESK_FUNC_SEL_BT_LOG)?;
    // The other half of the chip reads here that this one is up.
    io.wr8(SCOREBOARD + 3, NOTIFY_TP_MAJOR)?;
    io.power_is_on()
}

/// The radio die's supplies, in their order.
fn radio_supply<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    use xtal::*;
    let on = |bit| (ANAPAR_WL, bit, bit);
    io.set32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_PTA_1P3)?;
    xtal_write(io, ANAPAR_WL, GND_SHDN_WL, GND_SHDN_WL)?;
    io.set32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_RFC_1P3)?;
    let steps = [
        on(SHDN_WL),
        on(OFF_WEI),
        on(OFF_EI),
        (ANAPAR_WL, RFC2RF, 0),
        on(PON_WEI),
        on(PON_EI),
        (ANAPAR_WL, SRAM2RFC, 0),
        (SRAM_CTRL, SRAM_DIS, 0),
        (XMD_2, LDO_LPS, 0),
        (XMD_4, LPS_CAP, 0),
    ];
    steps.into_iter().try_for_each(|(offset, mask, value)| xtal_write(io, offset, mask, value))
}

/// Connects the identity store's supply to the core.
fn identity_store_supply<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.set32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK)?;
    io.set32(SYS_ISO_CTRL, ISO_EB2CORE)?;
    io.clr32(SYS_ISO_CTRL, PWC_EV2EF_B15)?;
    io.delay_us(1_000)?;
    io.clr32(SYS_ISO_CTRL, PWC_EV2EF_B14)?;
    io.clr32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK)
}
