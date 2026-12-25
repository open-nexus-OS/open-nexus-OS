// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A function of an SDIO card behind the transport (RFC-0135): what
//! `nexus_driverkit::sdio::host` asks of a [`Card`], done with [`Sdio`]. Bulk data goes straight
//! between the card and the object both processes map: the descriptors are built onto its runs, and
//! the lines of the range are maintained around the transfer.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (host-proven; the board is TASK-0248 P2)
//! TEST_COVERAGE: `tests/sdio.rs` — the transport's client over a real controller model
//! INVARIANTS: the descriptor table is this side's alone; the controller is told no address but
//!   the table's; a range the peer writes meanwhile costs the peer its data, nobody else's.

use core::ops::Range;

use nexus_abi::DmaRun;
use nexus_driverkit::sdio::host::{At, Card, Fail};
use nexus_driverkit::sdio::ops::Status;
use nexus_driverkit::{CacheOps, Direction, DmaBuffer, DmaMemory};
use nexus_hal::Bus;

use super::{Reg, Sdio};
use crate::adma::{self, AdmaError, DESC_BYTES};
use crate::regs::{ERR_CMD_CRC, ERR_CMD_TIMEOUT, ERR_DATA_CRC, ERR_DATA_TIMEOUT};
use crate::{Error, Platform};

/// The transport's object as the controller sees it. Another process maps it too, so nobody holds
/// a slice of it: only its addresses and the maintenance of a range.
pub trait Area {
    /// What the controller is programmed with, in the object's order.
    fn runs(&self) -> &[DmaRun];
    /// Writes the CPU's lines of `range` back: the device reads what the client wrote.
    fn clean(&self, range: Range<usize>);
    /// Writes the lines of `range` back and drops them: before the device writes, so that none
    /// lands on its data later, and after, so that the next read is memory's.
    fn flush(&self, range: Range<usize>);
}

/// The most errors in a row before the card counts as gone.
const LOST_AFTER: u32 = 8;

/// The opened function.
pub struct Port<B: Bus, P: Platform, A: Area, M: DmaMemory, C: CacheOps> {
    card: Sdio<B, P>,
    func: u8,
    area: A,
    table: Option<DmaBuffer<M, C>>,
    in_a_row: u32,
}

impl<B: Bus, P: Platform, A: Area, M: DmaMemory, C: CacheOps> Port<B, P, A, M, C> {
    /// `func` of `card` ([`Sdio::open`]ed) over `area`; `table` is one run below 4 GiB with room
    /// for the descriptors of the largest transfer.
    pub fn new(
        card: Sdio<B, P>,
        func: u8,
        area: A,
        mut table: DmaBuffer<M, C>,
    ) -> Result<Self, Error> {
        let [run] = table.runs() else { return Err(Error::DmaMemory(AdmaError::TableSplit)) };
        if run.bus % 4 != 0 || table.len() < DESC_BYTES {
            return Err(Error::DmaMemory(AdmaError::Unaligned));
        }
        if run.bus + run.len > 1 << 32 {
            return Err(Error::DmaMemory(AdmaError::Above4G));
        }
        // The largest transfer from the worst place: every piece must be the controller's to reach.
        let bytes: u64 = area.runs().iter().map(|run| run.len).sum();
        let largest = (card.max_transfer() as usize).min(bytes as usize);
        adma::build_at(area.runs(), bytes as usize - largest, largest, table.bytes_mut())
            .and_then(|_| adma::build(area.runs(), largest, table.bytes_mut()))
            .map_err(Error::DmaMemory)?;
        Ok(Self { card, func, area, table: Some(table), in_a_row: 0 })
    }

    /// The card.
    pub fn card(&self) -> &Sdio<B, P> {
        &self.card
    }

    /// The platform (for the owner's own loop).
    pub fn platform_mut(&mut self) -> &mut P {
        self.card.platform_mut()
    }

    /// Whether the card asked since its interrupt was let through; from then on it is masked.
    pub fn take_card_irq(&mut self) -> bool {
        self.card.take_card_irq()
    }

    /// Whether so many accesses failed in a row that nobody is there any more.
    pub fn lost(&self) -> bool {
        self.in_a_row >= LOST_AFTER
    }

    /// The card and the memory back: for a start from the beginning.
    pub fn into_parts(self) -> (Sdio<B, P>, A, Option<DmaBuffer<M, C>>) {
        (self.card, self.area, self.table)
    }

    fn reg(&self, at: At) -> Result<Reg, Fail> {
        if at.func != self.func {
            return Err(Fail { status: Status::Refused, aux: 0 });
        }
        Ok(Reg { func: at.func, addr: at.addr, fixed: at.fixed })
    }

    fn outcome<T>(&mut self, result: Result<T, Error>) -> Result<T, Fail> {
        match result {
            Ok(value) => {
                self.in_a_row = 0;
                Ok(value)
            }
            Err(error) => {
                self.in_a_row = self.in_a_row.saturating_add(1);
                Err(fail(error))
            }
        }
    }

    fn data(&mut self, at: At, offset: usize, len: u32, write: bool) -> Result<(), Fail> {
        let reg = self.reg(at)?;
        let gone = Fail { status: Status::BusGone, aux: 0 };
        let mut table = self.table.take().ok_or(gone)?;
        let range = offset..offset + len as usize;
        let built = adma::build_at(self.area.runs(), offset, len as usize, table.bytes_mut());
        let result = built.map_err(Error::DmaMemory).map(|_| {
            if write {
                self.area.clean(range.clone());
            } else {
                self.area.flush(range.clone());
            }
            table.runs().first().map_or(0, |run| run.bus as u32)
        });
        let table = table.for_device(Direction::ToDevice);
        let result = result.and_then(|bus| self.card.adma(reg, write, len, bus));
        self.table = Some(table.for_cpu());
        if !write {
            self.area.flush(range);
        }
        self.outcome(result)
    }
}

fn fail(error: Error) -> Fail {
    let (status, aux) = match error {
        Error::Io { flags, .. } => (Status::Card, u32::from(flags)),
        Error::Controller { status, .. } if status & (ERR_CMD_CRC | ERR_DATA_CRC) != 0 => {
            (Status::Crc, status)
        }
        Error::Controller { status, .. } if status & (ERR_CMD_TIMEOUT | ERR_DATA_TIMEOUT) != 0 => {
            (Status::Timeout, status)
        }
        Error::Timeout(_) => (Status::Timeout, 0),
        Error::Range | Error::DmaMemory(_) => (Status::Refused, 0),
        Error::Controller { status, .. } | Error::Adma { status, .. } => (Status::Card, status),
        _ => (Status::Card, 0),
    };
    Fail { status, aux }
}

impl<B: Bus, P: Platform, A: Area, M: DmaMemory, C: CacheOps> Card for Port<B, P, A, M, C> {
    fn byte(&mut self, at: At, write: Option<u8>, back: bool) -> Result<u8, Fail> {
        let reg = self.reg(at)?;
        let result = self.card.byte(reg, write, back);
        self.outcome(result)
    }

    fn read(&mut self, at: At, len: u32) -> Result<u32, Fail> {
        let reg = self.reg(at)?;
        let result = self.card.read(reg, len);
        self.outcome(result)
    }

    fn write(&mut self, at: At, len: u32, value: u32) -> Result<(), Fail> {
        let reg = self.reg(at)?;
        let result = self.card.write(reg, len, value);
        self.outcome(result)
    }

    fn read_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail> {
        self.data(at, offset, len, false)
    }

    fn write_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail> {
        self.data(at, offset, len, true)
    }

    fn card_irq(&mut self, on: bool) {
        self.card.card_irq(on);
    }

    fn now(&self) -> u64 {
        self.card.host().platform.now_us().saturating_mul(1000)
    }

    fn pause_us(&mut self, us: u32) {
        let platform = self.card.platform_mut();
        let until = platform.now_us().saturating_add(us.into());
        while platform.now_us() < until {
            platform.relax();
        }
    }
}
