// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The command and event channel of a chip whose firmware runs. OUT: commands, each in a place of
//! the data area, never more than the chip has pages for. IN: the interrupt brings the chip's
//! status and how much waits, then one read takes it, up to [`RX_BYTES`]; it is copied out of the
//! shared memory before a byte of it is looked at. A packet the read's end cut goes on in the next.
//! Until all the chip spoke of was read it says nothing new, not even by its interrupt (measured
//! 2026-12-27): the rest is read at once, and only then the interrupt is armed.
//!
//! INVARIANTS:
//! - The chip's length never sizes anything: no read is longer than [`RX_BYTES`].
//! - The interrupt is a level: it is armed again behind the last read, so what comes between the
//!   read and the arming fires it at once.

use alloc::vec::Vec;

use nexus_driverkit::sdio::seq::{Delivery, Held, Seq};

use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::transmit;
use crate::wire::{self, Acks, Command, Tx, CHANNEL_COMMAND, CHANNEL_HEAD, TX_HEAD};
use crate::Error;

/// A packet's place in the data area, and the places: a batch of them lies there at a time.
pub(crate) const PLACE: usize = 2048;
pub(crate) const PLACES: usize = 16;
/// Behind them: what comes in, and the most of one read.
const RX_AT: u32 = (PLACES * PLACE) as u32;
pub const RX_BYTES: u32 = 64 * 1024;
/// More than the chip has memory for: a number beyond it is no length.
pub const RX_NEVER: u32 = 1 << 20;
/// Behind that: the frames on their way out ([`crate::transmit`]).
pub(crate) const FRAMES_AT: u32 = RX_AT + RX_BYTES;
/// Bytes of the data area this driver uses.
pub const DATA_BYTES: usize = FRAMES_AT as usize + transmit::PLACES as usize * PLACE;

/// Bytes of one of the chip's pages.
pub(crate) const PAGE: u32 = 64;
/// Pages a command asks for before it goes: the chip's own precheck ([`crate::buffers`]).
const COMMAND_PAGES: u32 = 40;
const PAGES_US: u32 = 20_000;

/// The bus interface: how a write is taken, interrupt mask, status, bytes that wait, the receive
/// queue.
const LOCAL_TX_CONTROL: u32 = 0x1000;
const SAYS_WHAT_IS_FILLED: u32 = 1 << 13;
const LOCAL_INT_MASK: u32 = crate::power::LOCAL_INT_MASK;
const LOCAL_INT_STATUS: u32 = 0x1104;
const LOCAL_RX_BYTES: u32 = 0x1108;
const RX_QUEUE: u32 = 0x1F00;
/// Something waits in the receive queue.
const INT_RX: u32 = 1 << 0;
/// One of the chip's own interrupts ([`HIMR0`]): the firmware stopped.
const INT_CHIP: u32 = 1 << 16;

/// Opens the receive side: packets are gathered into one read, and the interrupt fires for them.
///
/// From here on the address of a write above one block says what was filled up to the block's end
/// instead of the length. That is the stock driver's way, and the one proven for packets gathered
/// into one write; a length there stops the firmware (measured 2026-12-26).
pub fn open<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    if io.bus().data_bytes() < DATA_BYTES {
        return Err(Error::NoRoom);
    }
    io.set32(LOCAL_TX_CONTROL, SAYS_WHAT_IS_FILLED)?;
    io.says_what_is_filled();
    io.wr32(LOCAL_INT_MASK, INT_CHIP)?;
    io.wr32(HIMR0, HALT_C2H_INT_EN)?;
    io.wr32(RXAGG_0, RXAGG_0_GATHER)?;
    io.wr32(RXAGG_1, RXAGG_1_GATHER)?;
    io.wr32(LOCAL_INT_MASK, INT_CHIP | INT_RX)
}

/// The commands' way out: one place after the other, each with the next number.
#[derive(Debug, Default)]
pub struct Commands {
    sequence: u8,
    place: usize,
}

impl Commands {
    /// Writes one command down; it goes with the next [`Io::flush`]. Its number comes back: the
    /// firmware's answers name it.
    pub fn send<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        command: Command,
        acks: Acks,
        body: &[u8],
    ) -> Result<u8, Error> {
        if wire::bus_len(TX_HEAD + CHANNEL_HEAD + body.len()) > PLACE {
            return Err(Error::NoRoom);
        }
        if self.place == PLACES {
            // Every place ran: the first one is free again.
            io.flush()?;
            self.place = 0;
        }
        io.wait_pages(COMMAND_PAGES, PAGES_US)?;
        let sequence = self.sequence;
        let head = command.head(sequence, body.len(), acks);
        put(io, self.place, Tx::command(), &[&head, body])?;
        self.sequence = sequence.wrapping_add(1);
        self.place += 1;
        Ok(sequence)
    }
}

/// Puts one packet into its place and writes down its transmit.
pub(crate) fn put<B: Bus>(
    io: &mut Io<B>,
    place: usize,
    tx: Tx,
    parts: &[&[u8]],
) -> Result<(), Error> {
    let at = (place * PLACE) as u32;
    let len = parts.iter().map(|part| part.len()).sum::<usize>();
    lay(io, at, &tx.head(len), parts)?;
    io.wr_packet(CHANNEL_COMMAND, at, TX_HEAD + len)
}

/// Lays a packet down at `at` of the data area, zeros behind it as far as the bus takes it.
pub(crate) fn lay<B: Bus>(io: &Io<B>, at: u32, head: &[u8], parts: &[&[u8]]) -> Result<(), Error> {
    let mut end = at;
    let mut inside = true;
    for part in core::iter::once(head).chain(parts.iter().copied()) {
        inside &= io.bus().put(end, part);
        end += part.len() as u32;
    }
    let len = (end - at) as usize;
    // What an earlier packet left behind this one stays here.
    let rest = [0u8; wire::BLOCK];
    inside &= io.bus().put(end, &rest[..wire::bus_len(len) - len]);
    inside.then_some(()).ok_or(Error::NoRoom)
}

/// Why the firmware stopped by itself, in its own number; `None` = it runs.
pub fn halt<B: Bus>(io: &mut Io<B>) -> Result<Option<u32>, Error> {
    if io.rd32(HALT_C2H_CTRL)? == 0 {
        return Ok(None);
    }
    io.rd32(HALT_C2H).map(Some)
}

/// What the interrupt said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// Nothing: arm again.
    Nothing,
    /// The chip's own reason: the firmware stopped ([`halt`] says why).
    Stopped,
    /// This many bytes wait ([`Receive::read`]); beyond [`RX_BYTES`] it takes more than one read.
    Bytes(u32),
}

/// The receive side's one read.
#[derive(Debug)]
pub struct Receive {
    status: Held,
    bytes: Held,
}

impl Receive {
    /// Arms the interrupt at the end of `seq`: when it fires, its reason and the length come with
    /// the wake.
    pub fn arm(seq: &mut Seq) -> Self {
        seq.on_irq(|reads| Self {
            status: reads.rd32(LOCAL_INT_STATUS),
            bytes: reads.rd32(LOCAL_RX_BYTES),
        })
    }

    /// What waits. An error: a number that is no length.
    pub fn waiting(&self, delivery: &Delivery) -> Result<Waiting, Error> {
        let (Some(status), Some(bytes)) = (delivery.value(self.status), delivery.value(self.bytes))
        else {
            return Err(Error::Interrupt);
        };
        if status & INT_CHIP != 0 {
            return Ok(Waiting::Stopped);
        }
        match bytes {
            0 => Ok(Waiting::Nothing),
            1..RX_NEVER => Ok(Waiting::Bytes(bytes)),
            _ => Err(Error::Length(bytes)),
        }
    }

    /// Writes the read of `waiting` bytes down, or of as many of them as one read takes.
    pub fn read(seq: &mut Seq, waiting: u32) {
        let bytes = waiting.min(RX_BYTES);
        seq.rd_data(RX_QUEUE, false, RX_AT, wire::read_len(bytes as usize) as u32);
    }

    /// What the read brought, copied behind what `out` holds of a packet the read before it cut.
    /// Returns the bytes; `None` outside the data area.
    pub fn take<B: Bus>(io: &Io<B>, waiting: u32, out: &mut Vec<u8>) -> Option<u32> {
        let bytes = waiting.min(RX_BYTES);
        let from = out.len();
        out.resize(from + bytes as usize, 0);
        io.bus().get(RX_AT, out.get_mut(from..)?).then_some(bytes)
    }
}
