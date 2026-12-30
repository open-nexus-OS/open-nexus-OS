// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, one hold of the transmitter around all of it)
//
// Derived from drivers/net/wireless/realtek/rtw89/{rtw8852b.c,rtw8852b_rfk.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The analogue part measured and corrected by the chip itself. At the start the converters; on
//! each channel the receiver's offset, the balance of its two branches, how strong it sends and
//! how its amplifier bends the signal.
//!
//! INVARIANTS:
//! - Nothing else is sent while this runs: the caller holds the transmitter.
//! - Only [`power`] sends something that leaves the antenna, and only when the caller says that
//!   this channel may be sent on.

/// The balance of the two branches a signal is sent and heard with.
mod balance;
/// The converters, and the receiver's offset.
mod converters;
/// How strong it sends.
mod power;
/// The amplifier's bend, undone before it.
mod predistortion;
/// Packets the baseband makes up itself.
mod test_packet;

use alloc::vec::Vec;

use super::access::{Path, ALL, PATHS, RF_ALL};
use super::channel::Tuned;
use super::factory::Factory;
use super::gain::Gain;
use super::regs::*;
use crate::bus::{Bus, Io};
use crate::Error;

/// What went wrong on a channel, by path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Failed {
    /// The two branches it sends or hears with are not balanced.
    pub balance: [bool; 2],
    /// The amplifier's bend is not corrected.
    pub predistortion: [bool; 2],
}

impl Failed {
    /// Something did.
    pub fn any(self) -> bool {
        self.balance.iter().chain(&self.predistortion).any(|failed| *failed)
    }
}

/// What one run leaves for the next.
pub(super) struct Calibration {
    power: power::Power,
    balance: balance::Balance,
    predistortion: predistortion::Predistortion,
}

impl Calibration {
    /// Once, after the calibration unit's table is loaded.
    pub(super) fn start<H: Bus>(io: &mut Io<H>) -> Result<Self, Error> {
        let predistortion = predistortion::Predistortion::start(io)?;
        for path in PATHS {
            converters::resistors(io, path)?;
        }
        converters::converters(io)?;
        listens(io)?;
        converters::offset(io, false)?;
        let (power, balance) = Default::default();
        Ok(Self { power, balance, predistortion })
    }

    /// The band changed: how strong it sends there, by what is known. Nothing is sent.
    pub(super) fn band<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        factory: &Factory,
        tuned: Tuned,
    ) -> Result<(), Error> {
        self.power.band(io, factory, tuned)
    }

    /// See [`power::Power::hold`].
    pub(super) fn hold<H: Bus>(&mut self, io: &mut Io<H>, tuned: Tuned) -> Result<(), Error> {
        self.power.hold(io, tuned)
    }

    /// Everything on a channel. With `may_send` the power is measured with packets that leave the
    /// antenna; without it the power stays at what is known of such chips.
    pub(super) fn channel<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        gain: &Gain,
        factory: &Factory,
        tuned: Tuned,
        may_send: bool,
    ) -> Result<Failed, Error> {
        listens(io)?;
        converters::offset(io, self.power.follows())?;
        listens(io)?;
        let balance = self.balance.run(io, tuned)?;
        self.power.channel(io, gain, factory, tuned, may_send)?;
        listens(io)?;
        let predistortion = self.predistortion.run(io, tuned, self.power.follows())?;
        Ok(Failed { balance, predistortion })
    }
}

/// How far apart the registers of the two paths are: near the calibration unit, and elsewhere.
const fn unit(path: Path) -> u32 {
    (path as u32) << 8
}

const fn side(path: Path) -> u32 {
    (path as u32) << 13
}

const LOWEST_BYTE: u32 = 0xFF;
const HIGHEST_BYTE: u32 = 0xFF00_0000;

/// What the calibration unit says of its routine, and that it is over.
const UNIT_STATE: u32 = 0xBFF8;
const OVER: u32 = 0x55;

/// Waits until neither path sends any more.
fn listens<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    const SENDS: u32 = 2;
    const LOOKS: u32 = 50;
    for path in PATHS {
        for _ in 0..LOOKS {
            if io.rf_get(path, RR_MOD, RR_MOD_MASK)? != SENDS {
                break;
            }
            io.delay_us(100)?;
        }
    }
    Ok(())
}

/// Registers of the baseband a routine changes for itself.
struct Kept<const N: usize>([(u32, u32); N]);

impl<const N: usize> Kept<N> {
    fn read<H: Bus>(io: &mut Io<H>, regs: [u32; N]) -> Result<Self, Error> {
        let mut kept = regs.map(|reg| (reg, 0));
        for (reg, value) in &mut kept {
            *value = io.bb(*reg)?;
        }
        Ok(Self(kept))
    }

    fn put_back<H: Bus>(self, io: &mut Io<H>) -> Result<(), Error> {
        self.0.iter().try_for_each(|(reg, value)| io.bb_put(*reg, ALL, *value))
    }
}

/// What the routines around the calibration unit change of the baseband.
const AROUND: [u32; 3] = [R_RXCCA, R_DPD_OFT_EN, R_P1_TXAGC_TH];
/// The same of a path's analogue part.
const ANALOGUE: [u32; 11] = [
    RR_RCKD, RR_LUTDBG, RR_RXA_LNA, RR_XALNA2, RR_IQGEN, RR_XGLNA2, RR_RXKPLL, RR_MOD, 0x02,
    RR_RSV1, RR_BBDC,
];

fn analogue<H: Bus>(io: &mut Io<H>, path: Path) -> Result<Vec<u32>, Error> {
    ANALOGUE.iter().map(|reg| io.rf_get(path, *reg, RF_ALL)).collect()
}

fn put_analogue_back<H: Bus>(io: &mut Io<H>, path: Path, kept: &[u32]) -> Result<(), Error> {
    ANALOGUE.iter().zip(kept).try_for_each(|(reg, value)| io.rf_all(path, *reg, *value))
}

/// One of two names.
const fn of<'a>(path: Path, a: &'a str, b: &'a str) -> &'a str {
    if path == 0 {
        a
    } else {
        b
    }
}
