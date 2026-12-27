// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! Registers over the bus. The chip code reads like register work, one line an access; what runs
//! are sequences: writes, masks and waits gather until a value is needed or the sequence is full.
//!
//! The chip's rules, as recorded:
//! - Before its power is on it answers CMD52 only. Every MAC register then goes through a window of
//!   the bus interface: the address, the data, a command, a ready bit, byte by byte.
//! - With the power on a 32-bit access goes to the register's own address; a write of 8 or 16 bits
//!   still goes through the window.

use nexus_abi::SharedMem;
use nexus_driverkit::sdio::client::{BusError, ClientSide, Host};
use nexus_driverkit::sdio::ops::{Kind, Status, MAX_DELAY_US, MAX_GAP_US, MAX_TRIES};
use nexus_driverkit::sdio::seq::{Seq, Val};

use crate::wire;
use crate::Error;

/// The window: the register's address with bit 31 set.
const WINDOW_ADDR: u32 = 0x1040;
const WINDOW_START: u32 = 1 << 31;
/// Bit 7 of the address's last byte: the access is done.
const WINDOW_READY: u32 = 0x1043;
const WINDOW_DATA: u32 = 0x1044;
const WINDOW_CMD: u32 = 0x1048;
const CMD_READ: u8 = 8;
/// The most operations of one access through the window.
const WINDOW_OPS: usize = 14;
const WINDOW_TRIES: u16 = 100;
const WINDOW_GAP_US: u16 = 20;
/// Between two looks at a register that takes its time.
const LOOK_US: u32 = 100;
/// The highest address of a register that is reached at its own address: 17 bits.
const LAST_DIRECT: u32 = 0x1_FFFF;
/// Between two looks at a register that is about to change.
const SOON_US: u32 = 10;
/// Free pages for a transmit in the low half.
pub(crate) const FREE_PAGES: u32 = 0x1110;
/// Between two looks at them.
const PAGES_GAP_US: u32 = 500;

/// The transport as the chip code needs it.
pub trait Bus {
    /// Runs a sequence to its end; it comes back with its values.
    fn run(&mut self, seq: Seq) -> Result<Seq, BusError>;
    /// Copies `bytes` into the shared data area; `false` outside it.
    fn put(&self, at: u32, bytes: &[u8]) -> bool;
    /// Copies out of the shared data area; `false` outside it.
    fn get(&self, at: u32, bytes: &mut [u8]) -> bool;
    /// Bytes of the data area.
    fn data_bytes(&self) -> usize;
}

/// The one bus there is: a client of the SD host service.
pub struct Sdio<M, H> {
    pub client: ClientSide<M>,
    pub host: H,
}

impl<M: SharedMem, H: Host> Bus for Sdio<M, H> {
    fn run(&mut self, seq: Seq) -> Result<Seq, BusError> {
        self.client.run(seq, &mut self.host)
    }

    fn put(&self, at: u32, bytes: &[u8]) -> bool {
        self.client.data_write(at, bytes)
    }

    fn get(&self, at: u32, bytes: &mut [u8]) -> bool {
        self.client.data_read(at, bytes)
    }

    fn data_bytes(&self) -> usize {
        self.client.data_bytes()
    }
}

/// Register work in the order it is written down.
pub struct Io<B> {
    bus: B,
    seq: Seq,
    powered: bool,
    /// The address of a long write says what was filled up; the bit that changes with each of them.
    filled: Option<bool>,
}

impl<B: Bus> Io<B> {
    /// For a chip whose power is off.
    pub fn new(bus: B) -> Self {
        Self { bus, seq: Seq::new(), powered: false, filled: None }
    }

    /// For a chip whose power is on.
    #[cfg(nexus_env = "host")]
    pub fn powered(bus: B) -> Self {
        Self { bus, seq: Seq::new(), powered: true, filled: None }
    }

    /// The transport, once what was written down ran.
    pub fn into_bus(mut self) -> Result<B, Error> {
        self.flush()?;
        Ok(self.bus)
    }

    /// The transport.
    pub fn bus(&self) -> &B {
        &self.bus
    }

    /// The transport, for what the driver runs beside the register work (the receive side). What
    /// was written down runs first: the bus sees everything in the order of the code.
    pub fn bus_mut(&mut self) -> Result<&mut B, Error> {
        self.flush()?;
        Ok(&mut self.bus)
    }

    /// From here on the registers answer at their own addresses.
    pub(crate) fn power_is_on(&mut self) -> Result<(), Error> {
        self.flush()?;
        self.powered = true;
        Ok(())
    }

    /// From here on the address of a write above one block says what was filled up behind the packet
    /// instead of its length: the chip was told so.
    pub(crate) fn says_what_is_filled(&mut self) {
        self.filled = Some(false);
    }

    /// Runs what was written down so far.
    pub fn flush(&mut self) -> Result<(), Error> {
        if !self.seq.is_empty() {
            let ran = self.run()?;
            self.reuse(ran);
        }
        Ok(())
    }

    fn run(&mut self) -> Result<Seq, Error> {
        self.bus.run(core::mem::take(&mut self.seq)).map_err(why)
    }

    fn reuse(&mut self, mut ran: Seq) {
        ran.clear();
        self.seq = ran;
    }

    /// The sequence, with room for `ops` more.
    fn room(&mut self, ops: usize) -> Result<&mut Seq, Error> {
        if !self.seq.has_room(ops) {
            self.flush()?;
        }
        Ok(&mut self.seq)
    }

    /// One access through the window, up to its ready bit.
    fn window(&mut self, reg: u32, cmd: u8, data: &[u8]) -> Result<&mut Seq, Error> {
        let powered = self.powered;
        let seq = self.room(WINDOW_OPS)?;
        let addr = reg | WINDOW_START;
        if powered {
            let mut word = [0; 4];
            word[..data.len()].copy_from_slice(data);
            seq.wr32(WINDOW_ADDR, addr);
            seq.wr32(WINDOW_DATA, u32::from_le_bytes(word));
            seq.wr32(WINDOW_CMD, cmd.into());
        } else {
            for (at, byte) in (WINDOW_ADDR..).zip(addr.to_le_bytes()) {
                seq.put8(at, byte);
            }
            for (at, byte) in (WINDOW_DATA..).zip(data) {
                seq.put8(at, *byte);
            }
            seq.put8(WINDOW_CMD, cmd);
        }
        seq.until(WINDOW_READY, 1, 0x80, 0x80, WINDOW_TRIES, WINDOW_GAP_US);
        Ok(seq)
    }

    /// `N` (1, 2 or 4) bytes through the window.
    fn window_read<const N: usize>(&mut self, reg: u32) -> Result<[u8; N], Error> {
        let seq = self.window(reg, CMD_READ, &[])?;
        let vals: [Val; N] = core::array::from_fn(|i| seq.get8(WINDOW_DATA + i as u32));
        let ran = self.run()?;
        let bytes = vals.map(|val| ran.value(val) as u8);
        self.reuse(ran);
        Ok(bytes)
    }

    /// Reads a register.
    pub fn rd32(&mut self, reg: u32) -> Result<u32, Error> {
        if !self.powered {
            return Ok(u32::from_le_bytes(self.window_read(reg)?));
        }
        let val = self.room(1)?.rd32(reg);
        let ran = self.run()?;
        let value = ran.value(val);
        self.reuse(ran);
        Ok(value)
    }

    /// Reads two bytes of a register.
    fn rd16(&mut self, reg: u32) -> Result<u16, Error> {
        if self.powered {
            return Ok((self.rd32(reg & !3)? >> (8 * (reg & 2))) as u16);
        }
        Ok(u16::from_le_bytes(self.window_read(reg)?))
    }

    /// Reads one byte of a register.
    pub fn rd8(&mut self, reg: u32) -> Result<u8, Error> {
        if self.powered {
            return Ok(self.rd32(reg & !3)?.to_le_bytes()[(reg & 3) as usize]);
        }
        Ok(self.window_read::<1>(reg)?[0])
    }

    /// Writes a register.
    pub fn wr32(&mut self, reg: u32, value: u32) -> Result<(), Error> {
        if self.powered && reg <= LAST_DIRECT {
            self.room(1)?.wr32(reg, value);
        } else {
            self.window(reg, 6, &value.to_le_bytes())?;
        }
        Ok(())
    }

    /// Writes two bytes of a register.
    pub fn wr16(&mut self, reg: u32, value: u16) -> Result<(), Error> {
        self.window(reg, 5, &value.to_le_bytes()).map(|_| ())
    }

    /// Writes one byte of a register.
    pub fn wr8(&mut self, reg: u32, value: u8) -> Result<(), Error> {
        self.window(reg, 4, &[value]).map(|_| ())
    }

    /// Clears `clear`, sets `set`, leaves the rest.
    pub fn mask32(&mut self, reg: u32, clear: u32, set: u32) -> Result<(), Error> {
        if self.powered {
            self.room(1)?.masked32(reg, clear, set);
            return Ok(());
        }
        let value = self.rd32(reg)?;
        self.wr32(reg, value & !clear | set)
    }

    /// [`Self::mask32`] that only sets.
    pub fn set32(&mut self, reg: u32, bits: u32) -> Result<(), Error> {
        self.mask32(reg, 0, bits)
    }

    /// [`Self::mask32`] that only clears.
    pub fn clr32(&mut self, reg: u32, bits: u32) -> Result<(), Error> {
        self.mask32(reg, bits, 0)
    }

    /// The same for two bytes.
    pub(crate) fn mask16(&mut self, reg: u32, clear: u16, set: u16) -> Result<(), Error> {
        let value = self.rd16(reg)?;
        self.wr16(reg, value & !clear | set)
    }

    /// The same for one byte.
    pub(crate) fn mask8(&mut self, reg: u32, clear: u8, set: u8) -> Result<(), Error> {
        let value = self.rd8(reg)?;
        self.wr8(reg, value & !clear | set)
    }

    /// One byte of the bus interface itself, by CMD52: it answers in every state of the chip.
    pub(crate) fn local8(&mut self, addr: u32, value: u8) -> Result<(), Error> {
        self.room(1)?.put8(addr, value);
        Ok(())
    }

    /// Waits at most about `within_us` for `value & mask == want`.
    pub fn wait32(&mut self, reg: u32, mask: u32, want: u32, within_us: u32) -> Result<(), Error> {
        if self.powered {
            // A longer wait looks less often, never longer.
            let gap = within_us.div_ceil(MAX_TRIES).clamp(LOOK_US, MAX_GAP_US);
            let tries = (within_us / gap).clamp(1, MAX_TRIES);
            self.room(1)?.until(reg, 4, mask, want, tries as u16, gap as u16);
            return Ok(());
        }
        let mut value = 0;
        for _ in 0..(within_us / LOOK_US).max(1) {
            value = self.rd32(reg)?;
            if value & mask == want {
                return Ok(());
            }
            self.delay_us(LOOK_US)?;
        }
        Err(Error::NotReached { reg, value })
    }

    /// Looks for at most about `within_us` whether `value & mask` becomes `want`. What was written
    /// down runs first; `None` = it did not, which is an answer here and no error.
    pub(crate) fn reached(
        &mut self,
        reg: u32,
        mask: u32,
        want: u32,
        within_us: u32,
    ) -> Result<Option<u32>, Error> {
        let gap = within_us.div_ceil(MAX_TRIES).clamp(SOON_US, MAX_GAP_US);
        let tries = (within_us / gap).clamp(1, MAX_TRIES);
        self.flush()?;
        let val = self.seq.until(reg, 4, mask, want, tries as u16, gap as u16);
        match self.run() {
            Ok(ran) => {
                let value = ran.value(val);
                self.reuse(ran);
                Ok(Some(value))
            }
            Err(Error::NotReached { .. }) => Ok(None),
            Err(why) => Err(why),
        }
    }

    /// Runs `ops` operations of a caller's own, together with what was written down before them.
    pub(crate) fn with<V>(
        &mut self,
        ops: usize,
        write_down: impl FnOnce(&mut Seq) -> V,
    ) -> Result<V, Error> {
        Ok(write_down(self.room(ops)?))
    }

    /// Runs what was written down and gives `read` its values.
    pub(crate) fn values<T>(&mut self, read: impl FnOnce(&Seq) -> T) -> Result<T, Error> {
        let ran = self.run()?;
        let values = read(&ran);
        self.reuse(ran);
        Ok(values)
    }

    /// Waits at most about `within_us` until the chip has `pages` free for a transmit.
    pub(crate) fn wait_pages(&mut self, pages: u32, within_us: u32) -> Result<(), Error> {
        let mut waited = 0;
        loop {
            let free = self.rd32(FREE_PAGES)?;
            if free & 0xFFFF >= pages {
                return Ok(());
            }
            if waited >= within_us {
                return Err(Error::NotReached { reg: FREE_PAGES, value: free });
            }
            waited += PAGES_GAP_US;
            self.delay_us(PAGES_GAP_US)?;
        }
    }

    /// Waits.
    pub fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        let mut left = us;
        while left > 0 {
            let step = left.min(MAX_DELAY_US);
            self.room(1)?.delay_us(step);
            left -= step;
        }
        Ok(())
    }

    /// Writes the packet of `len` bytes that lies at `at` of the data area to one of the chip's
    /// channels.
    pub(crate) fn wr_packet(&mut self, channel: u32, at: u32, len: usize) -> Result<(), Error> {
        let on_bus = wire::bus_len(len);
        let addr = match &mut self.filled {
            Some(odd) if on_bus > wire::BLOCK => {
                *odd = !*odd;
                wire::tx_addr_filled(channel, len, *odd)
            }
            _ => wire::tx_addr(channel, len),
        };
        self.room(1)?.wr_data(addr, false, at, on_bus as u32);
        Ok(())
    }

    /// What was written down, for the driver to hand over by itself.
    pub(crate) fn take(&mut self) -> Seq {
        core::mem::take(&mut self.seq)
    }
}

/// A wait that was not met is the chip's answer, everything else the bus's.
pub(crate) fn why(error: BusError) -> Error {
    match error {
        BusError::Failed { op, done }
            if op.kind == Kind::Until && done.status == Status::NotMet =>
        {
            Error::NotReached { reg: op.addr, value: done.value }
        }
        other => Error::Bus(other),
    }
}
