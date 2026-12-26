// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The command and event channel of a chip whose firmware runs. OUT: commands, each in a place of
//! the data area, never more than the chip has pages for. IN: the interrupt brings the chip's
//! status and how much waits, then one read takes all of it; it is copied out of the shared
//! memory before a byte of it is looked at.
//!
//! INVARIANTS:
//! - The chip's length never sizes anything: a read beyond [`RX_BYTES`] is refused.
//! - The interrupt is a level: it is armed again behind every read, so what comes between the
//!   read and the arming fires it at once.

use alloc::vec::Vec;

use nexus_driverkit::sdio::seq::{Delivery, Held, Seq};

use crate::bus::{Bus, Io};
use crate::regs::*;
use crate::wire::{self, Acks, Command, Tx, CHANNEL_COMMAND, CHANNEL_HEAD, TX_HEAD};
use crate::Error;

/// A packet's place in the data area, and the places: a batch of them lies there at a time.
pub(crate) const PLACE: usize = 2048;
pub(crate) const PLACES: usize = 16;
/// Behind them: what comes in, and the most of one read.
const RX_AT: u32 = (PLACES * PLACE) as u32;
pub const RX_BYTES: u32 = 64 * 1024;
/// Bytes of the data area this channel uses.
pub const DATA_BYTES: usize = PLACES * PLACE + RX_BYTES as usize;

/// Bytes of one of the chip's pages.
pub(crate) const PAGE: u32 = 64;
/// Pages a command asks for before it goes: the chip's own precheck ([`crate::buffers`]).
const COMMAND_PAGES: u32 = 40;
const PAGES_US: u32 = 20_000;

/// The bus interface: interrupt mask, status, bytes that wait, the receive queue.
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
/// The stock driver sets one more bit here, `0x20` at `0x1001`. It stays off: with it the chip takes
/// a transfer that is longer than its address says for an error, and the firmware stops (measured
/// 2026-12-26). A command above one block goes out in whole blocks, so it is longer.
pub fn open<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    if io.bus().data_bytes() < DATA_BYTES {
        return Err(Error::NoRoom);
    }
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
    let at = place * PLACE;
    let len = parts.iter().map(|part| part.len()).sum::<usize>();
    let head = tx.head(len);
    let mut end = at;
    let mut inside = true;
    for part in core::iter::once(&head[..]).chain(parts.iter().copied()) {
        inside &= io.bus().put(end as u32, part);
        end += part.len();
    }
    let on_bus = wire::bus_len(end - at);
    // What an earlier packet left behind this one stays here.
    let rest = [0u8; wire::BLOCK];
    inside &= io.bus().put(end as u32, &rest[..at + on_bus - end]);
    if !inside {
        return Err(Error::NoRoom);
    }
    io.wr_data(wire::tx_addr(CHANNEL_COMMAND, end - at), at as u32, on_bus as u32)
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
    /// This many bytes are to be read ([`Receive::read`]).
    Bytes(u32),
}

/// The receive side's one read, as long as whole packets wait.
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

    /// What waits. An error: a length no read may have.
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
            1..=RX_BYTES => Ok(Waiting::Bytes(bytes)),
            _ => Err(Error::Length(bytes)),
        }
    }

    /// Writes the read of `bytes` down.
    pub fn read(seq: &mut Seq, bytes: u32) {
        seq.rd_data(RX_QUEUE, false, RX_AT, wire::read_len(bytes as usize) as u32);
    }

    /// What the read brought, copied into `out`; `false` outside the data area.
    pub fn take<B: Bus>(io: &Io<B>, bytes: u32, out: &mut Vec<u8>) -> bool {
        out.clear();
        out.resize(bytes as usize, 0);
        io.bus().get(RX_AT, out)
    }
}
