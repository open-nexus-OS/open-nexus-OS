// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The command engine: issue a command, wait for its completion on the interrupt (errors
//! first), read the response; move a data phase by PIO or ADMA2; reset the lines after an
//! error so the next command starts clean. Waits sleep on the interrupt until a deadline
//! (`Platform::wait_irq`); only the inhibit bits — which raise no interrupt — are polled. A host
//! that asks for it (an SDIO function: a register access ends in microseconds) reads the status for
//! a bounded time first and lets it drive the line only when it then sleeps.
//! OWNERS: @runtime @drivers

use nexus_hal::Bus;

use crate::cmd::{Command, Resp};
use crate::host::{poll, rmw, Host, POLL_US};
use crate::regs::*;
use crate::{Error, Platform, Stage};

/// The command and data lines are free within this before a command.
pub const INHIBIT_TIMEOUT_US: u64 = 10_000;
/// A command completes within this (the card answers within 64 clocks; the rest is margin).
pub const COMMAND_TIMEOUT_US: u64 = 100_000;
/// A read completes within this, plus [`PER_BLOCK_US`] per block.
pub const READ_TIMEOUT_US: u64 = 250_000;
/// A write (programming included) completes within this, plus [`PER_BLOCK_US`] per block.
pub const WRITE_TIMEOUT_US: u64 = 1_000_000;
/// The per-block allowance on top of a data deadline.
pub const PER_BLOCK_US: u64 = 1_000;
/// The one block size of a sector-addressed eMMC.
pub const SECTOR: usize = 512;

/// The data phase of a command: `count` blocks of `size` bytes.
#[derive(Clone, Copy)]
pub(crate) struct Blocks {
    pub size: u16,
    pub count: u16,
}

impl Blocks {
    /// `count` sectors.
    pub fn sectors(count: u16) -> Self {
        Self { size: SECTOR as u16, count }
    }

    /// The block word: the size, the largest SDMA boundary (unused), the count.
    fn word(self) -> u32 {
        (u32::from(self.count) << 16) | (7 << 12) | u32::from(self.size & 0xFFF)
    }

    /// The transfer mode's bits: counted, and more than one.
    fn mode(self) -> u32 {
        TM_BLOCK_COUNT | if self.count > 1 { TM_MULTI } else { 0 }
    }
}

impl<B: Bus, P: Platform> Host<B, P> {
    /// A command without data; returns its response words. `busy_us` bounds the busy an
    /// R1b response may hold.
    pub(crate) fn command(&mut self, cmd: Command, busy_us: u64) -> Result<[u32; 4], Error> {
        let result = self.command_inner(cmd, busy_us);
        if result.is_err() {
            let lines = if cmd.resp == Resp::R1b { RESET_CMD | RESET_DATA } else { RESET_CMD };
            let _ = self.reset_lines(lines);
        }
        result
    }

    fn command_inner(&mut self, cmd: Command, busy_us: u64) -> Result<[u32; 4], Error> {
        self.issue(&cmd, 0, None)?;
        let deadline = self.platform.now_us().saturating_add(COMMAND_TIMEOUT_US);
        self.wait(INT_CMD_COMPLETE, Stage::Command, deadline, cmd.index)?;
        let resp = self.response(cmd.resp);
        if cmd.resp == Resp::R1b {
            let deadline = self.platform.now_us().saturating_add(busy_us);
            self.wait(INT_XFER_COMPLETE, Stage::Busy, deadline, cmd.index)?;
        }
        Ok(resp)
    }

    /// A read command whose data moves by PIO into `buf` (exactly `blocks`); returns the R1.
    pub(crate) fn read_pio(
        &mut self,
        cmd: Command,
        blocks: Blocks,
        buf: &mut [u8],
    ) -> Result<u32, Error> {
        let result = self.read_pio_inner(cmd, blocks, buf);
        if result.is_err() {
            let _ = self.reset_lines(RESET_CMD | RESET_DATA);
        }
        result
    }

    fn read_pio_inner(
        &mut self,
        cmd: Command,
        blocks: Blocks,
        buf: &mut [u8],
    ) -> Result<u32, Error> {
        self.issue(&cmd, TM_READ | blocks.mode(), Some(blocks))?;
        let r1 = self.response_r1(cmd.index)?;
        let deadline = self.data_deadline(blocks.count, false);
        let total = usize::from(blocks.count);
        for (i, block) in buf.chunks_mut(usize::from(blocks.size)).enumerate() {
            self.next_block(INT_BUF_READ, deadline, cmd.index, total - i)?;
            // The port is a word; a block's last bytes are the low ones of its last word.
            for word in block.chunks_mut(4) {
                let read = self.bus.read(DATA_PORT).to_le_bytes();
                word.copy_from_slice(&read[..word.len()]);
            }
        }
        self.wait(INT_XFER_COMPLETE, Stage::Data, deadline, cmd.index)?;
        self.residual()?;
        Ok(r1)
    }

    /// A write command whose data moves by PIO from `buf` (whole blocks); returns the R1.
    /// Transfer complete follows the card's busy, so the blocks are programmed when this
    /// returns (the boot loader's path: it writes the BSB before it loads).
    pub(crate) fn write_pio(
        &mut self,
        cmd: Command,
        blocks: Blocks,
        buf: &[u8],
    ) -> Result<u32, Error> {
        let result = self.write_pio_inner(cmd, blocks, buf);
        if result.is_err() {
            let _ = self.reset_lines(RESET_CMD | RESET_DATA);
        }
        result
    }

    fn write_pio_inner(&mut self, cmd: Command, blocks: Blocks, buf: &[u8]) -> Result<u32, Error> {
        self.issue(&cmd, blocks.mode(), Some(blocks))?;
        let r1 = self.response_r1(cmd.index)?;
        let deadline = self.data_deadline(blocks.count, true);
        let total = usize::from(blocks.count);
        for (i, block) in buf.chunks(usize::from(blocks.size)).enumerate() {
            self.next_block(INT_BUF_WRITE, deadline, cmd.index, total - i)?;
            for bytes in block.chunks(4) {
                let mut word = [0u8; 4];
                word[..bytes.len()].copy_from_slice(bytes);
                self.bus.write(DATA_PORT, u32::from_le_bytes(word));
            }
        }
        self.wait(INT_XFER_COMPLETE, Stage::Data, deadline, cmd.index)?;
        self.residual()?;
        Ok(r1)
    }

    /// A data command whose `blocks` move by ADMA2 through the descriptor table at bus
    /// address `table` (written and handed to the device by the caller); returns the R1.
    pub(crate) fn adma(
        &mut self,
        cmd: Command,
        write: bool,
        blocks: Blocks,
        table: u32,
    ) -> Result<u32, Error> {
        if self.caps & CAP_ADMA2 == 0 {
            return Err(Error::Unsupported);
        }
        let result = self.adma_inner(cmd, write, blocks, table);
        if result.is_err() {
            let _ = self.reset_lines(RESET_CMD | RESET_DATA);
        }
        result
    }

    fn adma_inner(
        &mut self,
        cmd: Command,
        write: bool,
        blocks: Blocks,
        table: u32,
    ) -> Result<u32, Error> {
        rmw(&self.bus, HOST_CTRL, HC1_DMA_MASK, HC1_ADMA2_32);
        self.bus.write(ADMA_ADDR, table);
        self.bus.write(ADMA_ADDR_HI, 0);
        let dir = if write { 0 } else { TM_READ };
        self.issue(&cmd, TM_DMA | dir | blocks.mode(), Some(blocks))?;
        let r1 = self.response_r1(cmd.index)?;
        let deadline = self.data_deadline(blocks.count, write);
        self.wait(INT_XFER_COMPLETE, Stage::Data, deadline, cmd.index)?;
        self.residual()?;
        Ok(r1)
    }

    /// Wait for the lines, program the block word and the argument, issue.
    fn issue(&mut self, cmd: &Command, mode: u32, data: Option<Blocks>) -> Result<(), Error> {
        let busy = data.is_some() || cmd.resp == Resp::R1b;
        let inhibit = PS_CMD_INHIBIT | if busy { PS_DAT_INHIBIT } else { 0 };
        poll(&self.bus, &mut self.platform, Stage::Inhibit, INHIBIT_TIMEOUT_US, POLL_US, |b| {
            b.read(PRESENT) & inhibit == 0
        })?;
        if let Some(blocks) = data {
            self.bus.write(BLOCK, blocks.word());
        }
        self.bus.write(ARGUMENT, cmd.arg);
        self.bus.write(XFER_CMD, cmd.word(mode, data.is_some()));
        Ok(())
    }

    /// Wait for the command's completion and return its R1.
    fn response_r1(&mut self, cmd: u8) -> Result<u32, Error> {
        let deadline = self.platform.now_us().saturating_add(COMMAND_TIMEOUT_US);
        self.wait(INT_CMD_COMPLETE, Stage::Command, deadline, cmd)?;
        Ok(self.bus.read(RESPONSE))
    }

    fn response(&self, resp: Resp) -> [u32; 4] {
        match resp {
            Resp::None => [0; 4],
            Resp::R2 => [0, 4, 8, 12].map(|at| self.bus.read(RESPONSE + at)),
            Resp::R1 | Resp::R1b | Resp::R3 => [self.bus.read(RESPONSE), 0, 0, 0],
        }
    }

    fn data_deadline(&self, blocks: u16, write: bool) -> u64 {
        let base = if write { WRITE_TIMEOUT_US } else { READ_TIMEOUT_US };
        let limit = base + u64::from(blocks) * PER_BLOCK_US;
        self.platform.now_us().saturating_add(limit)
    }

    /// A transfer that completed with blocks left is short.
    fn residual(&self) -> Result<(), Error> {
        match (self.bus.read(BLOCK) >> 16) as u16 {
            0 => Ok(()),
            remaining => Err(Error::ShortTransfer { remaining }),
        }
    }

    /// Wait until one of `want` latches — an error bit first — and clear what was taken.
    fn wait(&mut self, want: u32, stage: Stage, deadline: u64, cmd: u8) -> Result<(), Error> {
        self.wait_for(want, stage, deadline, cmd).map(|_| ())
    }

    /// The next block of a PIO transfer: the buffer is ready (`true`), or the controller ended
    /// the transfer before it (`false` — it completed instead of asking for the block).
    fn next_block(
        &mut self,
        buffer: u32,
        deadline: u64,
        cmd: u8,
        left: usize,
    ) -> Result<(), Error> {
        let fired = self.wait_for(buffer | INT_XFER_COMPLETE, Stage::Data, deadline, cmd)?;
        if fired & INT_XFER_COMPLETE == 0 {
            return Ok(());
        }
        // Ended early: what the controller counts as left is short; if it counts nothing, the
        // blocks this side still holds are.
        self.residual()?;
        Err(Error::ShortTransfer { remaining: u16::try_from(left).unwrap_or(u16::MAX) })
    }

    /// Waits for any bit of `want`; returns the ones that fired (cleared).
    fn wait_for(&mut self, want: u32, stage: Stage, deadline: u64, cmd: u8) -> Result<u32, Error> {
        let began = self.spin_us.map(|us| (self.platform.now_us(), us));
        let spin = began.map(|(now, us)| now.saturating_add(us));
        let mut asked = false;
        let ended = loop {
            let status = self.bus.read(INT_STATUS);
            self.note_card_irq(status);
            if status & ERR_ALL != 0 {
                self.bus.write(INT_STATUS, status & INT_USED);
                break Err(if status & ERR_ADMA != 0 {
                    Error::Adma { cmd, status: self.bus.read(ADMA_ERROR) & 0xFF }
                } else {
                    Error::Controller { cmd, status: status & ERR_ALL }
                });
            }
            if status & want != 0 {
                self.bus.write(INT_STATUS, status & want);
                break Ok(status & want);
            }
            let now = self.platform.now_us();
            if now >= deadline {
                break Err(Error::Timeout(stage));
            }
            if let Some(until) = spin {
                if now < until {
                    self.platform.relax();
                    continue;
                }
                if !asked {
                    // A status that latched before this drives the line at once: no wake is lost.
                    asked = true;
                    self.signal(want | ERR_ALL);
                }
            }
            self.platform.wait_irq(deadline);
        };
        if asked {
            self.signal(0);
            self.looks.slept += 1;
        } else if let Some((began, _)) = began {
            let took = self.platform.now_us().saturating_sub(began);
            self.looks.ended += 1;
            self.looks.total_us += took;
            self.looks.longest_us = self.looks.longest_us.max(took);
        }
        ended
    }
}

/// Whole blocks, at least one, at most what one transfer counts.
pub(crate) fn blocks_of(len: usize) -> Result<u16, Error> {
    if len == 0 || !len.is_multiple_of(SECTOR) {
        return Err(Error::Range);
    }
    u16::try_from(len / SECTOR).map_err(|_| Error::Range)
}
