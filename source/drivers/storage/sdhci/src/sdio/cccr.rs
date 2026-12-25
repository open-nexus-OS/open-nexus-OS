// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Function 0 of an SDIO card (SDIO 3.00 §6, §16): its common control registers, and the
//! chain of tuples that names the card. What comes from the card is data: the chain is followed for
//! a bounded number of bytes, inside the address space, and only the tuple needed is read out.
//! OWNERS: @runtime @drivers

use crate::Error;

/// The last address of a function (17 bits).
pub const LAST_ADDR: u32 = 0x1_FFFF;

/// The revisions: this register set (low half), the specification (high half).
pub const REVISION: u32 = 0x00;
/// The register set that has the 1.8 V modes.
pub const REVISION_300: u8 = 3;
/// One bit per function: enable.
pub const IO_ENABLE: u32 = 0x02;
/// One bit per function: ready.
pub const IO_READY: u32 = 0x03;
/// One bit per function: may interrupt; bit 0 lets any.
pub const INT_ENABLE: u32 = 0x04;
/// [`INT_ENABLE`]: the master bit.
pub const INT_MASTER: u8 = 1 << 0;
/// Abort a function's transfer (its number), or reset the card.
pub const IO_ABORT: u32 = 0x06;
/// [`IO_ABORT`]: reset.
pub const IO_RESET: u8 = 1 << 3;
/// The bus.
pub const BUS: u32 = 0x07;
/// [`BUS`]: the width field.
pub const BUS_WIDTH: u8 = 3;
/// [`BUS`]: four data lines.
pub const BUS_4_BIT: u8 = 2;
/// What the card can do.
pub const CAPABILITY: u32 = 0x08;
/// [`CAPABILITY`]: CMD53 moves blocks.
pub const MULTI_BLOCK: u8 = 1 << 1;
/// [`CAPABILITY`]: a low-speed card.
pub const LOW_SPEED: u8 = 1 << 6;
/// [`CAPABILITY`]: a low-speed card with four data lines.
pub const WIDE: u8 = 1 << 7;
/// The information structure's address, three bytes.
pub const CIS_POINTER: u32 = 0x09;
/// The bus speed.
pub const SPEED: u32 = 0x13;
/// [`SPEED`]: high speed is supported.
pub const SPEED_HIGH_SUPPORT: u8 = 1 << 0;
/// [`SPEED`]: the mode field.
pub const SPEED_FIELD: u8 = 7 << 1;
/// [`SPEED`]: high speed, SDR25 at 1.8 V.
pub const SPEED_HIGH: u8 = 1 << 1;
/// [`SPEED`]: SDR50.
pub const SPEED_SDR50: u8 = 2 << 1;
/// The 1.8 V modes supported.
pub const UHS: u32 = 0x14;
/// [`UHS`]: SDR50.
pub const UHS_SDR50: u8 = 1 << 0;
/// The interrupt's extension.
pub const INT_EXTENSION: u32 = 0x16;
/// [`INT_EXTENSION`]: the interrupt can do without a clock.
pub const INT_ASYNC_SUPPORT: u8 = 1 << 0;
/// [`INT_EXTENSION`]: and shall.
pub const INT_ASYNC_ENABLE: u8 = 1 << 1;

/// Each function's basic registers lie this far apart, from function 1 on.
pub const FBR_STRIDE: u32 = 0x100;
/// In them: the block size, two bytes.
pub const FBR_BLOCK_SIZE: u32 = 0x10;

/// The tuple that ends the chain.
const TUPLE_END: u8 = 0xFF;
/// A tuple of one byte that says nothing.
const TUPLE_NULL: u8 = 0x00;
/// The tuple that names the manufacturer: vendor and device.
const TUPLE_MANUFACTURER: u8 = 0x20;
/// The most bytes read of the chain.
const CHAIN_MAX: u32 = 1024;
/// Where it may lie.
const CIS_FIRST: u32 = 0x1000;
const CIS_LAST: u32 = 0x1_7FFF;

/// What the information structure says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cis {
    /// The manufacturer.
    pub vendor: u16,
    /// Its card.
    pub device: u16,
}

impl Cis {
    /// Follows the chain with `get`, one register of function 0 at a time.
    pub fn read(mut get: impl FnMut(u32) -> Result<u8, Error>) -> Result<Self, Error> {
        let mut pointer = 0;
        for i in 0..3 {
            pointer |= u32::from(get(CIS_POINTER + i)?) << (8 * i);
        }
        if !(CIS_FIRST..=CIS_LAST).contains(&pointer) {
            return Err(Error::Cis);
        }
        let end = (pointer + CHAIN_MAX).min(CIS_LAST + 1);
        let mut at = pointer;
        let mut next = || {
            if at >= end {
                return Err(Error::Cis);
            }
            at += 1;
            get(at - 1)
        };
        let mut found = None;
        loop {
            let code = match next()? {
                TUPLE_END => return found.ok_or(Error::Cis),
                TUPLE_NULL => continue,
                code => code,
            };
            let len = next()?;
            if len == TUPLE_END {
                return found.ok_or(Error::Cis);
            }
            let mut body = [0u8; 4];
            for i in 0..usize::from(len) {
                let byte = next()?;
                if let Some(slot) = body.get_mut(i) {
                    *slot = byte;
                }
            }
            if code == TUPLE_MANUFACTURER && len >= 4 && found.is_none() {
                let [v0, v1, d0, d1] = body;
                let vendor = u16::from_le_bytes([v0, v1]);
                found = Some(Self { vendor, device: u16::from_le_bytes([d0, d1]) });
            }
        }
    }
}
