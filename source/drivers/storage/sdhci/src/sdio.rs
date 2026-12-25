// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: An SDIO card: from power-up to a function that answers, and the two commands that reach
//! it (SDIO 3.00). [`Sdio::init`] is the specification's sequence — an I/O reset, CMD0, CMD5 until
//! the card is ready, CMD11 when it can go to 1.8 V, CMD3, CMD7, the common control registers and
//! the information structure by CMD52 — then the fastest mode the host, the slot and the card share
//! that needs no tuning. [`Sdio::open`] sets a function's block size and enables it. After that a
//! register is one CMD52 or one CMD53 of at most four bytes, a queue or a buffer one CMD53 by
//! ADMA2. [`port`] puts the function behind the transport (RFC-0135).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (host-proven; the board is TASK-0248 P2)
//! TEST_COVERAGE: `tests/sdio.rs` — the stock system's recorded enumeration command for command, a
//!   card already at 1.8 V, both widths, the errors, the rejects
//! INVARIANTS: what the card says is range-checked before it is used; an access never repeats
//!   itself (the address may be a queue); after an error the lines are reset and the function's
//!   transfer aborted, so the next access starts clean.

use nexus_hal::Bus;

use crate::card::{HS_HZ, IDENT_HZ, POWER_UP_US};
use crate::cmd::{Command, Resp};
use crate::engine::Blocks;
use crate::host::{Host, HostReset, Timing};
use crate::proto::{index as mmc, status};
use crate::regs::ERR_CMD_TIMEOUT;
use crate::{Error, Platform, Stage};

pub mod cccr;
pub mod port;

use cccr::Cis;

/// Command indices.
pub mod index {
    /// The card's voltage window and its functions (R4).
    pub const IO_SEND_OP_COND: u8 = 5;
    /// The switch to 1.8 V.
    pub const VOLTAGE_SWITCH: u8 = 11;
    /// One byte.
    pub const IO_RW_DIRECT: u8 = 52;
    /// Bytes or blocks.
    pub const IO_RW_EXTENDED: u8 = 53;
}

/// CMD5 (response): the card finished power-up.
const OCR_READY: u32 = 1 << 31;
/// CMD5: ask for 1.8 V signalling, or: the card can switch to it now.
const OCR_1V8: u32 = 1 << 24;
/// CMD5: 3.2 to 3.4 V.
const OCR_WINDOW: u32 = 3 << 20;
/// R5 flags: an error, a wrong function, out of range. Its two highest are, as in R6, about the
/// command before: a command the card cannot read or does not take gets no response at all.
const R5_ERRORS: u32 = 0x0B00;
/// R6 flag: an error.
const R6_ERRORS: u32 = 0x2000;
/// R6 flags: the command before had a CRC error, or was illegal.
const R6_BEFORE: u32 = 0xC000;
/// Without the 1.8 V modes and high speed.
const DEFAULT_HZ: u32 = 25_000_000;
const SDR25_HZ: u32 = 50_000_000;
const SDR50_HZ: u32 = 100_000_000;
/// The card finishes power-up within this.
const OP_COND_TIMEOUT_US: u64 = 1_000_000;
const OP_COND_POLL_US: u64 = 1_000;
/// An enabled function reports ready within this.
const FUNCTION_READY_US: u64 = 500_000;
/// A register access is over within this, nearly always; only then the engine sleeps on the line.
/// Below the cost of a hop to another process, to be set from the board's measured completion time.
pub const SPIN_US: u64 = 20;
/// The most blocks of one CMD53.
pub const MAX_BLOCKS: u32 = 511;

/// The fastest mode [`Sdio::init`] may choose. None of them needs tuning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Speed {
    /// 25 MHz.
    Default,
    /// 50 MHz: high speed at 3.3 V, SDR25 at 1.8 V.
    High,
    /// 100 MHz at 1.8 V.
    Sdr50,
}

/// What the card said about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The I/O functions it has.
    pub functions: u8,
    /// The common control registers' revision byte.
    pub revision: u8,
    /// Its information structure's vendor and device.
    pub vendor: u16,
    /// See [`Facts::vendor`].
    pub device: u16,
    /// CMD53 may move blocks.
    pub blocks: bool,
    /// The bus runs at 1.8 V.
    pub low_voltage: bool,
    /// When it got its address it had just missed a command: it took a disturbance of the lines
    /// for one, which happens now and then at the change to 1.8 V. No command of the start was
    /// lost, or the start would have ended there.
    pub missed: bool,
}

/// An access inside a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reg {
    /// The function.
    pub func: u8,
    /// The address, 17 bits.
    pub addr: u32,
    /// The address stays while the bytes move.
    pub fixed: bool,
}

impl Reg {
    /// An address of `func`.
    pub const fn new(func: u8, addr: u32) -> Self {
        Self { func, addr, fixed: false }
    }
}

/// An init that failed: the host back (for another attempt) and why.
pub struct InitFailure<B: Bus, P: Platform> {
    /// The host.
    pub host: Host<B, P>,
    /// Why.
    pub error: Error,
    /// The proof of the reset it began with; `None` = the controller did not read back quiet, so
    /// memory it was told of before may still be in its use.
    pub reset: Option<HostReset>,
}

/// An SDIO card, selected, its bus at the mode chosen.
pub struct Sdio<B: Bus, P: Platform> {
    host: Host<B, P>,
    facts: Facts,
    speed: Speed,
    reset: HostReset,
    /// The opened function's block size.
    block: u16,
}

impl<B: Bus, P: Platform> Sdio<B, P> {
    /// Brings the card from any state to the fastest mode at or below `ceiling`. A card that a
    /// system before this one left at 1.8 V is accepted.
    pub fn init(mut host: Host<B, P>, ceiling: Speed) -> Result<Self, InitFailure<B, P>> {
        host.spin_us = Some(SPIN_US);
        let reset = match host.reset() {
            Ok(reset) => reset,
            Err(error) => return Err(InitFailure { host, error, reset: None }),
        };
        match bring_up(&mut host, ceiling) {
            Ok((facts, speed)) => Ok(Self { host, facts, speed, reset, block: 0 }),
            Err(error) => Err(InitFailure { host, error, reset: Some(reset) }),
        }
    }

    /// The host back: for a start from the beginning, the only way to reset the card.
    pub fn into_host(self) -> Host<B, P> {
        self.host
    }

    /// The proof of the reset this card came up from; no address was told to the controller since.
    pub fn host_reset(&self) -> &HostReset {
        &self.reset
    }

    /// What the card said about itself.
    pub fn facts(&self) -> Facts {
        self.facts
    }

    /// The mode the bus runs at.
    pub fn speed(&self) -> Speed {
        self.speed
    }

    /// The host.
    pub fn host(&self) -> &Host<B, P> {
        &self.host
    }

    /// The platform (for a caller's own waits).
    pub fn platform_mut(&mut self) -> &mut P {
        self.host.platform_mut()
    }

    /// Sets the block size of `func`, enables it, waits until it is ready and lets it raise the
    /// card's interrupt (which the host masks until [`Self::card_irq`]).
    pub fn open(&mut self, func: u8, block_bytes: u16) -> Result<(), Error> {
        if func == 0 || func > self.facts.functions {
            return Err(Error::NoFunction);
        }
        if !block_bytes.is_power_of_two() || !(4..=2048).contains(&block_bytes) {
            return Err(Error::Range);
        }
        let host = &mut self.host;
        let fbr = u32::from(func) * cccr::FBR_STRIDE;
        for (i, byte) in block_bytes.to_le_bytes().into_iter().enumerate() {
            put(host, fbr + cccr::FBR_BLOCK_SIZE + i as u32, byte)?;
        }
        let bit = 1u8 << func;
        let enabled = get(host, cccr::IO_ENABLE)?;
        put(host, cccr::IO_ENABLE, enabled | bit)?;
        let deadline = host.platform.now_us().saturating_add(FUNCTION_READY_US);
        while get(host, cccr::IO_READY)? & bit == 0 {
            if host.platform.now_us() >= deadline {
                return Err(Error::Timeout(Stage::FunctionReady));
            }
            host.platform.delay_us(OP_COND_POLL_US);
        }
        let enabled = get(host, cccr::INT_ENABLE)?;
        put(host, cccr::INT_ENABLE, enabled | bit | cccr::INT_MASTER)?;
        self.block = block_bytes;
        Ok(())
    }

    /// The most bytes one [`Self::adma`] of the opened function moves.
    pub fn max_transfer(&self) -> u32 {
        let blocks = if self.facts.blocks { MAX_BLOCKS } else { 1 };
        blocks * u32::from(self.block)
    }

    /// CMD52: reads the byte, or writes `write`; with `back` the register is read after the write.
    pub fn byte(&mut self, at: Reg, write: Option<u8>, back: bool) -> Result<u8, Error> {
        let result = direct(&mut self.host, at, write, back);
        self.after(at.func, result)
    }

    /// CMD53: reads the 1, 2 or 4 bytes at `at`.
    pub fn read(&mut self, at: Reg, len: u32) -> Result<u32, Error> {
        let mut raw = [0u8; 4];
        let n = small(len)?;
        let cmd = extended(at, false, Count::Bytes(len))?;
        let blocks = Blocks { size: len as u16, count: 1 };
        let result = self.host.read_pio(cmd, blocks, &mut raw[..n]).and_then(r5);
        self.after(at.func, result)?;
        Ok(u32::from_le_bytes(raw))
    }

    /// CMD53: writes the low 1, 2 or 4 bytes of `value` to `at`.
    pub fn write(&mut self, at: Reg, len: u32, value: u32) -> Result<(), Error> {
        let n = small(len)?;
        let cmd = extended(at, true, Count::Bytes(len))?;
        let blocks = Blocks { size: len as u16, count: 1 };
        let result = self.host.write_pio(cmd, blocks, &value.to_le_bytes()[..n]).and_then(r5);
        self.after(at.func, result).map(|_| ())
    }

    /// CMD53: moves `len` bytes by ADMA2 through the descriptor table at bus address `table`: at
    /// most one block in bytes, more in whole blocks.
    pub fn adma(&mut self, at: Reg, write: bool, len: u32, table: u32) -> Result<(), Error> {
        let block = u32::from(self.block);
        if len == 0 || len > self.max_transfer() || (len > block && !len.is_multiple_of(block)) {
            return Err(Error::Range);
        }
        let (count, blocks) = if len.is_multiple_of(block) && self.facts.blocks {
            let count = (len / block) as u16;
            (Count::Blocks(len / block), Blocks { size: self.block, count })
        } else {
            (Count::Bytes(len), Blocks { size: len as u16, count: 1 })
        };
        let cmd = extended(at, write, count)?;
        let result = self.host.adma(cmd, write, blocks, table).and_then(r5);
        self.after(at.func, result).map(|_| ())
    }

    /// Lets the card's interrupt through, or masks it.
    pub fn card_irq(&mut self, on: bool) {
        self.host.set_card_irq(on);
    }

    /// Whether the card asked since its interrupt was let through; from then on it is masked.
    pub fn take_card_irq(&mut self) -> bool {
        self.host.take_card_irq()
    }

    /// After an error: whatever the function still moves is aborted. The lines are reset already.
    fn after<T>(&mut self, func: u8, result: Result<T, Error>) -> Result<T, Error> {
        if result.is_err() {
            let _ = put(&mut self.host, cccr::IO_ABORT, func & 7);
        }
        result
    }
}

fn small(len: u32) -> Result<usize, Error> {
    match len {
        1 | 2 | 4 => Ok(len as usize),
        _ => Err(Error::Range),
    }
}

enum Count {
    Bytes(u32),
    Blocks(u32),
}

/// The bits both commands share: the direction, the function, the address.
fn target(at: Reg, write: bool) -> Result<u32, Error> {
    if at.func > 7 || at.addr > cccr::LAST_ADDR {
        return Err(Error::Range);
    }
    Ok(u32::from(write) << 31 | u32::from(at.func) << 28 | at.addr << 9)
}

fn extended(at: Reg, write: bool, count: Count) -> Result<Command, Error> {
    let (mode, n) = match count {
        // 512 bytes are written as 0; more do not fit the byte mode.
        Count::Bytes(n) if n <= 512 => (0, n & 0x1FF),
        Count::Bytes(_) => return Err(Error::Range),
        Count::Blocks(n) => (1 << 27, n),
    };
    let moves = if at.fixed { 0 } else { 1 << 26 };
    Ok(Command::new(index::IO_RW_EXTENDED, target(at, write)? | mode | moves | n, Resp::R1))
}

/// Refuses an R5 with error flags.
fn r5(response: u32) -> Result<u32, Error> {
    if response & R5_ERRORS != 0 {
        let flags = (response >> 8) as u8;
        return Err(Error::Io { cmd: index::IO_RW_EXTENDED, flags });
    }
    Ok(response)
}

fn direct<B: Bus, P: Platform>(
    host: &mut Host<B, P>,
    at: Reg,
    write: Option<u8>,
    back: bool,
) -> Result<u8, Error> {
    let raw = if write.is_some() && back { 1 << 27 } else { 0 };
    let data = u32::from(write.unwrap_or(0));
    let arg = target(at, write.is_some())? | raw | data;
    let response = host.command(Command::new(index::IO_RW_DIRECT, arg, Resp::R1), 0)?[0];
    if response & R5_ERRORS != 0 {
        let flags = (response >> 8) as u8;
        return Err(Error::Io { cmd: index::IO_RW_DIRECT, flags });
    }
    Ok(response as u8)
}

/// A common control register.
fn get<B: Bus, P: Platform>(host: &mut Host<B, P>, addr: u32) -> Result<u8, Error> {
    direct(host, Reg::new(0, addr), None, false)
}

fn put<B: Bus, P: Platform>(host: &mut Host<B, P>, addr: u32, value: u8) -> Result<(), Error> {
    direct(host, Reg::new(0, addr), Some(value), false).map(|_| ())
}

/// A command whose R1 must carry no error.
fn plain<B: Bus, P: Platform>(host: &mut Host<B, P>, index: u8, arg: u32) -> Result<u32, Error> {
    let r1 = host.command(Command::new(index, arg, Resp::R1), 0)?[0];
    if r1 & status::ERRORS != 0 {
        return Err(Error::CardStatus { cmd: index, status: r1 });
    }
    Ok(r1)
}

/// CMD5 until the card is ready; `arg` 0 asks what it can.
fn op_cond<B: Bus, P: Platform>(host: &mut Host<B, P>, arg: u32) -> Result<u32, Error> {
    let deadline = host.platform.now_us().saturating_add(OP_COND_TIMEOUT_US);
    loop {
        let cmd = Command::new(index::IO_SEND_OP_COND, arg, Resp::R3);
        let ocr = match host.command(cmd, 0) {
            Ok([ocr, ..]) => ocr,
            Err(Error::Controller { status, .. }) if status & ERR_CMD_TIMEOUT != 0 => {
                return Err(Error::NoFunction);
            }
            Err(other) => return Err(other),
        };
        if arg == 0 || ocr & OCR_READY != 0 {
            return Ok(ocr);
        }
        if host.platform.now_us() >= deadline {
            return Err(Error::Timeout(Stage::OpCond));
        }
        host.platform.delay_us(OP_COND_POLL_US);
    }
}

/// From a controller just reset to a selected card.
fn bring_up<B: Bus, P: Platform>(
    host: &mut Host<B, P>,
    ceiling: Speed,
) -> Result<(Facts, Speed), Error> {
    host.set_width(1)?;
    host.set_timing(Timing::Legacy, IDENT_HZ)?;
    host.platform.delay_us(POWER_UP_US);
    // A card another system left running hears only this; one that just came up does not answer.
    let _ = put(host, cccr::IO_ABORT, cccr::IO_RESET);
    host.command(Command::new(mmc::GO_IDLE, 0, Resp::None), 0)?;
    host.platform.delay_us(POWER_UP_US);

    let ocr = op_cond(host, 0)?;
    let functions = (ocr >> 28 & 7) as u8;
    if functions == 0 {
        return Err(Error::NoFunction);
    }
    if ocr & OCR_WINDOW == 0 {
        return Err(Error::Voltage);
    }
    let ocr = op_cond(host, OCR_1V8 | OCR_WINDOW)?;
    let mut low_voltage = ocr & OCR_1V8 != 0;
    if low_voltage {
        plain(host, index::VOLTAGE_SWITCH, 0)?;
        host.switch_1v8(IDENT_HZ)?;
    }
    let r6 = host.command(Command::new(mmc::SET_RELATIVE_ADDR, 0, Resp::R1), 0)?[0];
    if r6 & R6_ERRORS != 0 {
        return Err(Error::CardStatus { cmd: mmc::SET_RELATIVE_ADDR, status: r6 });
    }
    plain(host, mmc::SELECT_CARD, r6 & 0xFFFF_0000)?;

    let revision = get(host, cccr::REVISION)?;
    let capability = get(host, cccr::CAPABILITY)?;
    let (mut uhs, mut clockless) = (0, false);
    if revision & 0xF >= cccr::REVISION_300 {
        uhs = get(host, cccr::UHS)?;
        let ext = get(host, cccr::INT_EXTENSION)?;
        if ext & cccr::INT_ASYNC_SUPPORT != 0 {
            // The interrupt works on four data lines without a running clock.
            put(host, cccr::INT_EXTENSION, ext | cccr::INT_ASYNC_ENABLE)?;
            clockless = true;
        }
    }
    host.settle_card_irq(clockless);
    let cis = Cis::read(|addr| get(host, addr))?;

    let mut width = 1;
    if host.max_width() >= 4 && (capability & cccr::LOW_SPEED == 0 || capability & cccr::WIDE != 0)
    {
        let bus = get(host, cccr::BUS)?;
        put(host, cccr::BUS, bus & !cccr::BUS_WIDTH | cccr::BUS_4_BIT)?;
        width = 4;
    }
    host.set_width(width)?;

    if !low_voltage && uhs != 0 {
        // It has the 1.8 V modes and does not offer the switch: it was switched before.
        host.signal_1v8()?;
        low_voltage = true;
    }
    let speed = select_speed(host, ceiling, low_voltage, uhs)?;
    let facts = Facts {
        functions,
        revision,
        vendor: cis.vendor,
        device: cis.device,
        blocks: capability & cccr::MULTI_BLOCK != 0,
        low_voltage,
        missed: r6 & R6_BEFORE != 0,
    };
    Ok((facts, speed))
}

fn select_speed<B: Bus, P: Platform>(
    host: &mut Host<B, P>,
    ceiling: Speed,
    low_voltage: bool,
    uhs: u8,
) -> Result<Speed, Error> {
    let now = get(host, cccr::SPEED)?;
    let high = now & cccr::SPEED_HIGH_SUPPORT != 0;
    let sdr50 = low_voltage && uhs & cccr::UHS_SDR50 != 0;
    let (speed, field, timing, hz) = match ceiling {
        Speed::Sdr50 if high && sdr50 => (Speed::Sdr50, cccr::SPEED_SDR50, Timing::Sdr50, SDR50_HZ),
        Speed::High | Speed::Sdr50 if high && low_voltage => {
            (Speed::High, cccr::SPEED_HIGH, Timing::Sdr25, SDR25_HZ)
        }
        Speed::High | Speed::Sdr50 if high => (Speed::High, cccr::SPEED_HIGH, Timing::Hs, HS_HZ),
        _ => (Speed::Default, 0, Timing::Legacy, DEFAULT_HZ),
    };
    if field != 0 {
        put(host, cccr::SPEED, now & !cccr::SPEED_FIELD | field)?;
    }
    host.set_timing(timing, hz.min(SDR50_HZ))?;
    Ok(speed)
}
