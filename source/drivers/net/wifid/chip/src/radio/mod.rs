// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2024  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, one radio, its state in one value)
//
// Derived from drivers/net/wireless/realtek/rtw89/{core.c,phy.c,rtw8852b.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The radio behind the MAC: two paths, 2.4 and 5 GHz. It is started once, set to a channel, and
//! calibrated on it.
//!
//! INVARIANTS:
//! - A channel is set together with what may be sent on it ([`Allowance`]); while it changes
//!   nothing is sent.
//! - What the factory wrote about this chip stays in here: it is its identity.

mod access;
mod baseband;
mod cal;
mod channel;
mod coex;
mod factory;
mod gain;
mod limits;
mod mailbox;
mod regs;
mod tables;
mod tune;

pub use cal::Failed;
pub(crate) use channel::reported;
pub use channel::{Tuned, Width};
pub use limits::Allowance;

use alloc::vec::Vec;

use crate::bus::{Bus, Io};
use crate::channel::Commands;
use crate::wire::{Acks, Command};
use crate::Error;
use access::PATHS;
use cal::Calibration;
use channel::Part;
use factory::Factory;
use gain::Gain;
use mailbox::Mailbox;
use tables::Board;

/// Parts of the radio that say when they are ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// The unit the calibration runs on.
    Calibration,
    /// The clock that makes the channel's frequency.
    Synthesizer,
}

/// See the module.
pub struct Radio {
    board: Board,
    factory: Factory,
    gain: Gain,
    mailbox: Mailbox,
    calibration: Calibration,
    tuned: Option<Tuned>,
}

/// The front ends with an odd number share an antenna with the other radio.
fn shares_antenna(board: Board) -> bool {
    board.front_end % 2 == 1
}

/// The channel the radio was calibrated on, for the firmware: it keeps two of them.
const CALIBRATED: Command = Command { category: 2, class: 10, function: 2 };

/// Registers of the radio in one command to the firmware.
const PAGE_WORDS: usize = 500;

impl Radio {
    /// Starts the radio of a chip whose firmware runs. Nothing is sent and no channel is set.
    pub fn start<H: Bus>(io: &mut Io<H>, commands: &mut Commands, cut: u8) -> Result<Self, Error> {
        let factory = factory::read(io)?;
        let board = Board { front_end: factory.front_end, cut };
        let mut gain = Gain::load(board)?;

        baseband::restart(io)?;
        baseband::load(io, board)?;
        for path in PATHS {
            let mut kept = Vec::new();
            io.load_radio(path, board, |word| kept.extend_from_slice(&word.to_le_bytes()))?;
            // The firmware writes these again when it wakes the radio.
            for (page, words) in kept.chunks(PAGE_WORDS * 4).enumerate() {
                let command = Command { category: 2, class: 8 + path as u8, function: page as u8 };
                commands.send(io, command, Acks::NONE, words)?;
            }
        }
        coex::begin(io, shares_antenna(board))?;
        coex::take_antenna(io)?;

        baseband::thermometers(io)?;
        gain.read_base(io)?;
        baseband::begin(io, &factory)?;
        baseband::calibration_unit(io, board)?;
        let calibration = Calibration::start(io)?;
        baseband::power_zero(io)?;
        baseband::trims(io, &factory)?;
        baseband::both_antennas(io)?;
        gain.set_measured(io, &factory, Part::TwoFour)?;
        coex::share(io, true)?;
        baseband::switches(io)?;
        baseband::frame_reports(io, true)?;
        let mailbox = Mailbox::default();
        Ok(Self { board, factory, gain, mailbox, calibration, tuned: None })
    }

    /// The country this chip was made for: two letters, or other bytes when its maker named none.
    pub fn country(&self) -> [u8; 2] {
        self.factory.country
    }

    /// Sets a channel and what may be sent on it. `false` = the radio does not hold the frequency:
    /// it hears nothing there.
    pub fn tune<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        to: Tuned,
        allowed: Allowance,
    ) -> Result<bool, Error> {
        let open = self.mailbox.hold(io)?;
        baseband::frame_reports(io, false)?;
        baseband::stop(io)?;
        tune::mac(io, to)?;
        tune::baseband(io, &self.gain, &self.factory, to)?;
        let holds = tune::radio(io, to)?;
        limits::set(io, to, allowed)?;
        baseband::frame_reports(io, true)?;
        baseband::go(io, to.is_two_four())?;
        self.mailbox.may_transmit(io, open)?;
        if self.tuned.is_none_or(|before| before.is_two_four() != to.is_two_four()) {
            self.calibration.band(io, &self.factory, to)?;
        }
        coex::share(io, to.is_two_four() && shares_antenna(self.board))?;
        self.tuned = Some(to);
        Ok(holds)
    }

    /// Calibrates on the channel that is set. With `may_send` a few packets leave the antenna, to
    /// measure how strong it sends: only where the country's rules let this station begin.
    pub fn calibrate<H: Bus>(
        &mut self,
        io: &mut Io<H>,
        commands: &mut Commands,
        may_send: bool,
    ) -> Result<Failed, Error> {
        let Some(tuned) = self.tuned else { return Ok(Failed::default()) };
        let open = self.mailbox.hold(io)?;
        let failed = self.calibration.channel(io, &self.gain, &self.factory, tuned, may_send)?;
        self.mailbox.may_transmit(io, open)?;
        let channel = u32::from(tuned.center());
        let body = [channel, channel, 0, 0, channel].map(u32::to_le_bytes);
        commands.send(io, CALIBRATED, Acks::NONE, body.as_flattened())?;
        Ok(failed)
    }

    /// Before the firmware moves the radio for a scan that comes back to this channel: the station
    /// sends there as strongly as it does now.
    pub fn hold_power<H: Bus>(&mut self, io: &mut Io<H>) -> Result<(), Error> {
        self.tuned.map_or(Ok(()), |tuned| self.calibration.hold(io, tuned))
    }

    /// The firmware moved the radio, for a scan: no channel is set any more.
    pub fn moved(&mut self) {
        self.tuned = None;
    }
}
