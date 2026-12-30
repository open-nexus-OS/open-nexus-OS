// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust; one station on the first port, whose
// registers are written once and not switch by switch)
//
// Derived from drivers/net/wireless/realtek/rtw89/{mac.c,fw.c,fw.h,cam.c,cam.h} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! This chip as a station that belongs to no network yet: its port (the clock it will share with a
//! network, what it does around beacons), its rows in the chip's tables, and what the firmware is
//! told of it. There is one station: the first port, the first row of every table.

use crate::association::Member;
use crate::bus::{Bus, Io};
use crate::channel::Commands;
use crate::regs::*;
use crate::wire::{Acks, Command};
use crate::Error;

/// How it sends, for each station of the table: 32 bytes a row.
const DMAC_TABLE: u32 = 0x1880_0000;
const CMAC_TABLE: u32 = 0x1884_0000;
/// A row of the second one as it is before anything is known, from its second word on.
const CMAC_ROW: [u32; 7] = [0x400A_0004, 0, 0, 0, 0x0E43_000B, 0, 0x000B_8109];

/// In units of 1,024 us, until a network says its own.
const BEACON_INTERVAL: u16 = 100;
/// Around a beacon, in units of 32 us: how long nothing else is sent, and how early the chip is up.
const BEACON_HOLD: u32 = 200;
const BEACON_SETUP: u32 = 2;
const BEACON_TARGET_EARLY: u32 = 5;
const BEACON_EARLY: u32 = 160;
/// Before the last of them is set, the port's clock runs.
const CLOCK_US: u32 = 20;

/// The commands about it.
const PAUSE: Command = Command { category: 1, class: 9, function: 8 };
pub(crate) const JOIN: Command = Command { category: 1, class: 8, function: 0 };
pub(crate) const SENDING: Command = Command { category: 1, class: 5, function: 2 };

/// The body of [`JOIN`]: joined to nobody, as a station.
pub(crate) const NOBODY: u32 = 1 << 8 | 1 << 26;

/// A command on its way, by which the firmware's answer is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sent {
    pub command: Command,
    pub sequence: u8,
}

impl Commands {
    /// Sends a command that is to say how it went.
    pub(crate) fn ask<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        command: Command,
        body: &[u8],
    ) -> Result<Sent, Error> {
        Ok(Sent { command, sequence: self.send(io, command, Acks::DONE, body)? })
    }
}

pub(crate) fn bytes<const WORDS: usize>(words: [u32; WORDS]) -> [[u8; 4]; WORDS] {
    words.map(u32::to_le_bytes)
}

/// Makes the station. The last command comes back; its answer is the last one.
pub fn begin<B: Bus>(
    io: &mut Io<B>,
    commands: &mut Commands,
    address: [u8; 6],
) -> Result<(Member, Sent), Error> {
    io.wr32(MGNT_FLTR, TO_STATION)?;
    port(io, None)?;
    rows(io)?;
    // Not held: nobody of the 128 stations is, in four words, and in four more who is meant.
    commands.send(io, PAUSE, Acks::RECEIVED, bytes([0, 0, 0, 0, 1, 0, 0, 0]).as_flattened())?;
    commands.ask(io, Command::ROLE, &role())?;
    commands.ask(io, JOIN, bytes([NOBODY]).as_flattened())?;
    let mut member = Member::new(address);
    member.set_address(io, commands, address)?;
    let sent = commands.ask(io, SENDING, bytes(sending()).as_flattened())?;
    Ok((member, sent))
}

/// How a station sends that belongs to nobody: with both antennas. The words from the ninth on say
/// which bits are meant.
pub(crate) fn sending() -> [u32; 17] {
    let mut words = [0; 17];
    words[0] = 1 << 7;
    words[6] = 0b11 << 16 | 1 << 22;
    words[9] = 1 << 21;
    words[13] = 0b111 << 9;
    words[14] = 0xFFFF << 16;
    words[15] = 0b11 << 18 | 0xF << 24;
    words
}

/// The body of [`Command::ROLE`]: made, a station.
fn role() -> [u8; 4] {
    const STATION: u32 = 1 << 13;
    STATION.to_le_bytes()
}

/// The first port. In a network, whose beacons come every `interval` units, it takes the network's
/// clock for its own and keeps quiet around its beacons; without one nothing it hears moves it.
pub(crate) fn port<B: Bus>(io: &mut Io<B>, interval: Option<u16>) -> Result<(), Error> {
    const INFRASTRUCTURE: u32 = 2 << 10;
    let of_a_network = NET_TYPE_MASK | RX_BSSID_FIT_EN | TSF_UDT_EN;
    let sends = TXBCN_RPT_EN | RXBCN_RPT_EN | TBTT_PROHIB_EN | BRK_SETUP | BCNTX_EN;
    io.clr32(PORT_CFG_P0, PORT_FUNC_EN | of_a_network | sends)?;
    if interval.is_some() {
        // Its clock begins anew.
        io.set32(PORT_CFG_P0, TSFTR_RST)?;
        io.wr32(BCN_CNT_TMR_P0, 0)?;
        let quiet = TBTT_PROHIB_EN | BRK_SETUP;
        let shared = INFRASTRUCTURE | RX_BSSID_FIT_EN | TSF_UDT_EN;
        io.mask32(PORT_CFG_P0, TSFTR_RST, quiet | shared)?;
    }
    let interval = interval.unwrap_or(BEACON_INTERVAL);
    io.mask32(BCN_SPACE_CFG_P0, BCN_SPACE_MASK, interval.into())?;
    io.wr8(P0MB_HGQ_WINDOW_CFG_0, 0)?;
    io.set32(MD_TSFT_STMP_CTL, UPD_HGQMD | UPD_TIMIE)?;
    io.mask32(BCN_ERR_FLAG_P0, DTIM_NUM_MASK, 1 << 24)?;
    io.clr32(MBSSID_DROP_0, PORT_DROP_P0)?;
    io.mask32(TBTT_PROHIB_P0, TBTT_AROUND_MASK, BEACON_HOLD << 16 | BEACON_SETUP)?;
    io.clr32(BCN_AREA_P0, BCN_MSK_AREA_MASK)?;
    io.mask32(BCNERLYINT_CFG_P0, TBTTERLY_MASK, BEACON_TARGET_EARLY << 16)?;
    io.mask32(TBTT_AGG_P0, TBTT_AGG_NUM_MASK, 1 << 24)?;
    io.clr32(PTCL_BSS_COLOR_0, BSS_COLOR_P0)?;
    io.clr32(MBSSID_CTRL, P0MB_ALL_MASK)?;
    io.set32(PORT_CFG_P0, PORT_FUNC_EN)?;
    io.delay_us(CLOCK_US)?;
    io.mask32(BCNERLYINT_CFG_P0, BCNERLY_MASK, BEACON_EARLY)?;
    io.clr32(BCN_PSR_RPT_P0, BCAID_P0_MASK)
}

fn rows<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    for word in 0..4 {
        io.wr32(FILTER_MODEL_ADDR, DMAC_TABLE + 4 * word)?;
        io.wr32(INDIR_ACCESS_ENTRY, 0)?;
    }
    io.wr32(FILTER_MODEL_ADDR, CMAC_TABLE)?;
    io.wr32(INDIR_ACCESS_ENTRY, 4)?;
    for (reg, value) in (INDIR_ACCESS_ENTRY + 4..).step_by(4).zip(CMAC_ROW) {
        io.wr32(reg, value)?;
    }
    Ok(())
}
