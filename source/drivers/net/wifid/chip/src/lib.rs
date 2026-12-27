// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

#![cfg_attr(not(nexus_env = "host"), no_std)]
#![forbid(unsafe_code)]

//! The WiFi chip's host side: power, firmware, the command and event channel. Pure: it writes
//! sequences for the SDIO transport (RFC-0135) and reads what comes back; the service around it
//! owns the endpoints, so the same code runs against the model chip and on the board.
//!
//! CONTEXT: `wifid` (the driver process) links this crate and the station library; the SD host
//!   service executes the sequences. What the bus carries was measured on the board
//!   (docs/board/measurements/2026-12-22-wifi-sdio, 2026-12-23-wifi-public-firmware); what the
//!   registers mean comes from the openly licensed driver of the chip family. A file derived from
//!   it says so in its head (ADR-0116).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! TEST_COVERAGE: `tests/` — the recorded bring-up, setup and opening of the receive side replayed
//!   register for register, the published image downloaded into the model chip, a command answered,
//!   the recorded channel through the codec, the rejects
//!
//! INVARIANTS:
//! - An image reaches the chip only through [`image::Image::admit`]: its digest is listed for this
//!   chip's cut.
//! - Nothing the chip sends is believed: every length is checked before a byte is used.
//! - Before the power is on the chip sees CMD52 only.

extern crate alloc;

/// The station as a member of a network.
pub mod association;
/// The chip's memory between its users.
mod buffers;
/// Registers over the bus, batched into sequences.
pub mod bus;
/// Commands out, events and frames in.
pub mod channel;
/// The firmware's way into the chip.
pub mod download;
/// The firmware container and the image in it.
pub mod image;
/// The MAC set up for operation.
pub mod mac;
/// The chip on the host: registers, power, download, for this crate's and the driver's tests.
#[cfg(nexus_env = "host")]
pub mod model;
/// From a cold chip to one whose registers answer.
pub mod power;
/// The radio: its start, channels, calibration, how strong it may send.
pub mod radio;
/// What the chip says about a frame, and how it was received.
pub mod reception;
/// The registers.
mod regs;
/// A scan the firmware runs.
pub mod scan;
/// This chip as a station.
pub mod station;
/// Frames on their way out.
pub mod transmit;
/// What the bus carries: descriptors, commands, events.
pub mod wire;

use nexus_driverkit::sdio::client::BusError;

/// The function's vendor and device, as the SD host reports them.
pub const VENDOR: u16 = 0x024C;
/// See [`VENDOR`].
pub const DEVICE: u16 = 0xB852;

/// Why the chip did not come up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The bus, or the service that owns it.
    Bus(BusError),
    /// A register did not reach the value in its time.
    NotReached { reg: u32, value: u32 },
    /// The chip was not reset: its power is still on from an earlier driver.
    StillOn,
    /// The image is not one this chip takes.
    Image(image::Refused),
    /// The chip took the image and says why it does not run.
    Firmware(download::State),
    /// More than the shared data area holds.
    NoRoom,
    /// The firmware stopped by itself, and its number for why.
    Halted(u32),
    /// What the interrupt was to bring did not come, or it came without a reason.
    Interrupt,
    /// The chip says that more waits than a read may take.
    Length(u32),
    /// A table of the radio has no rows for this chip.
    Table,
    /// What the factory wrote into the chip cannot be read.
    Store,
    /// A part of the radio did not come up.
    Radio(radio::Unit),
    /// The firmware answered another question than the one asked.
    Answer(u8),
}

impl From<image::Refused> for Error {
    fn from(why: image::Refused) -> Self {
        Self::Image(why)
    }
}

/// What the chip says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The cut: 0 is the first one.
    pub cut: u8,
}

/// What runs on the chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running {
    /// See [`Identity::cut`].
    pub cut: u8,
    /// The firmware's version: major, minor, sub, index.
    pub firmware: [u8; 4],
}

/// From a reset chip to one that runs: identity, power, the way for the image, the image, the MAC.
/// Nothing comes in before [`channel::open`]. `image` is the image alone ([`image::find`] takes it
/// out of its container).
pub fn start<B: bus::Bus>(io: &mut bus::Io<B>, image: &[u8]) -> Result<Running, Error> {
    let identity = power::identify(io)?;
    // Before anything is switched on: an image that is refused leaves the chip off.
    let image = image::Image::admit(image, identity.cut)?;
    power::on(io)?;
    download::prepare(io)?;
    download::run(io, &image)?;
    mac::setup(io)?;
    io.flush()?;
    Ok(Running { cut: identity.cut, firmware: image.version() })
}
