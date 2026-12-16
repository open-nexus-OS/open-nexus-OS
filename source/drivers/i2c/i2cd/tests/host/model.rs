// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A model of the I2C controller (fact sheet §1–§5) with one EEPROM on its bus: a byte cycle
//! starts when the driver writes CR with TB; it ends with ITE (sent; ACKNAK|BED when nobody
//! acknowledged), IRF (received, the byte in DBR) and MSD when STOP was asked. Status is W1C
//! through the 0xfffc0000 mask. The lines (BMR) can be held low for a number of recovery
//! requests; arbitration can be lost at a chosen byte.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use i2cd::controller::*;
use nexus_hal::Bus;

pub struct Model {
    regs: RefCell<HashMap<usize, u32>>,
    pub writes: RefCell<Vec<(usize, u32)>>,
    pub eeprom: RefCell<[u8; 256]>,
    pub addr: u8,
    /// Recovery requests before SDA is released (0 = the lines are free).
    pub sda_low_for: Cell<u32>,
    /// Lose arbitration on this byte cycle (counted from 0).
    pub lose_on: Cell<Option<u32>>,
    cycles: Cell<u32>,
    pointer: Cell<u8>,
    /// After an address+W, the next written byte sets the pointer.
    expect_pointer: Cell<bool>,
    reading: Cell<bool>,
    /// The last address was not acknowledged: the next cycle only stops.
    nacked: Cell<bool>,
}

impl Model {
    pub fn new(addr: u8) -> Self {
        let mut eeprom = [0u8; 256];
        for (i, b) in eeprom.iter_mut().enumerate() {
            *b = (i as u8) ^ 0x5a;
        }
        Model {
            regs: RefCell::new(HashMap::new()),
            writes: RefCell::new(Vec::new()),
            eeprom: RefCell::new(eeprom),
            addr,
            sda_low_for: Cell::new(0),
            lose_on: Cell::new(None),
            cycles: Cell::new(0),
            pointer: Cell::new(0),
            expect_pointer: Cell::new(false),
            reading: Cell::new(false),
            nacked: Cell::new(false),
        }
    }

    pub fn word(&self, addr: usize) -> u32 {
        self.regs.borrow().get(&addr).copied().unwrap_or(0)
    }

    fn raise(&self, bits: u32) {
        let sr = self.word(SR);
        self.regs.borrow_mut().insert(SR, sr | bits);
    }

    fn cycle(&self, cr: u32) {
        // ACKNAK is not W1C: it reports the acknowledge of the LAST byte, so every cycle
        // renews it (a NAK must not outlive its byte into the next transfer).
        let sr = self.word(SR);
        self.regs.borrow_mut().insert(SR, sr & !SR_ACKNAK);
        let n = self.cycles.get();
        self.cycles.set(n + 1);
        if self.lose_on.get() == Some(n) {
            self.raise(SR_ALD);
            return;
        }
        let stop = if cr & CR_STOP != 0 { SR_MSD } else { 0 };
        if cr & CR_START != 0 {
            let byte = (self.word(DBR) & 0xff) as u8;
            self.nacked.set(byte >> 1 != self.addr);
            if self.nacked.get() {
                self.raise(SR_ITE | SR_ACKNAK | SR_BED);
                return;
            }
            self.reading.set(byte & 1 != 0);
            self.expect_pointer.set(byte & 1 == 0);
            self.raise(SR_ITE);
            return;
        }
        if self.nacked.get() {
            self.raise(stop);
            return;
        }
        if self.reading.get() {
            let p = self.pointer.get();
            let byte = self.eeprom.borrow()[usize::from(p)];
            self.pointer.set(p.wrapping_add(1));
            self.regs.borrow_mut().insert(DBR, u32::from(byte));
            self.raise(SR_IRF | stop);
        } else {
            let byte = (self.word(DBR) & 0xff) as u8;
            if self.expect_pointer.get() {
                self.pointer.set(byte);
                self.expect_pointer.set(false);
            } else {
                let p = self.pointer.get();
                self.eeprom.borrow_mut()[usize::from(p)] = byte;
                self.pointer.set(p.wrapping_add(1));
            }
            self.raise(SR_ITE | stop);
        }
    }

    /// The handler's read-and-acknowledge: SR read, its W1C part written back.
    pub fn take_status(&self) -> u32 {
        let sr = self.word(SR);
        self.write(SR, sr & SR_W1C);
        sr
    }
}

impl Bus for Model {
    fn read(&self, addr: usize) -> u32 {
        if addr == BMR {
            return if self.sda_low_for.get() > 0 { 0b10 } else { 0b11 };
        }
        self.word(addr)
    }

    fn write(&self, addr: usize, value: u32) {
        self.writes.borrow_mut().push((addr, value));
        match addr {
            SR => {
                let sr = self.word(SR);
                self.regs.borrow_mut().insert(SR, sr & !(value & SR_W1C));
            }
            CR => {
                self.regs.borrow_mut().insert(CR, value);
                if value & CR_RSTREQ != 0 {
                    let left = self.sda_low_for.get();
                    self.sda_low_for.set(left.saturating_sub(1));
                } else if value & CR_TB != 0 {
                    self.cycle(value);
                }
            }
            _ => {
                self.regs.borrow_mut().insert(addr, value);
            }
        }
    }
}
