// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: An SDIO card with one function, as the specification describes it (SDIO 3.00, the parts
//! the driver speaks): the voltage handshake and the switch to 1.8 V, the relative address, the
//! common control registers with their read-only bits, the information structure, block sizes,
//! function enable and ready, CMD52 and CMD53, an interrupt that is a level. It answers only what
//! its state, its clock and its voltage allow. Every CMD52 is logged as the stock system's
//! recording writes it, so a sequence compares line for line.
//! OWNERS: @runtime @drivers

use std::collections::{BTreeMap, VecDeque};

/// The vendor and device in the information structure.
pub const VENDOR: u16 = 0x1234;
/// See [`VENDOR`].
pub const DEVICE: u16 = 0x5678;

/// Where the bytes of a CMD53 go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub func: u8,
    pub addr: u32,
    pub fixed: bool,
}

impl Target {
    pub fn of(arg: u32) -> Self {
        Self { func: (arg >> 28 & 7) as u8, addr: arg >> 9 & 0x1_FFFF, fixed: arg & (1 << 26) == 0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Idle,
    Ready,
    Standby,
    Selected,
}

/// The bus voltage as the card drives it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Voltage {
    High,
    /// CMD11 was taken: the command and data lines are low until the clock ran again at 1.8 V.
    Switching,
    Low,
}

pub struct IoCard {
    /// Function 0.
    pub common: BTreeMap<u32, u8>,
    /// Function 1.
    pub regs: BTreeMap<u32, u8>,
    /// What was written to a fixed address, read back from one.
    pub queue: VecDeque<u8>,
    /// Every CMD52: `R f0 00000 43`.
    pub log: Vec<String>,
    /// The card asks.
    pub irq: bool,
    /// The function reports ready after this many reads of the ready register.
    pub ready_after: u32,
    /// Flags on the next response of a function's access.
    pub flags: u32,
    /// The card never lets DAT0 go after CMD11.
    pub never_switches: bool,
    /// How often it was reset, power-up included.
    pub resets: u32,
    state: State,
    voltage: Voltage,
    /// Since when the clock runs, or stands (us).
    since: u64,
    running: bool,
    /// It saw the clocks its power-up needs.
    awake: bool,
    /// Since when the clock runs at 1.8 V, until the first command after it.
    switched: Option<u64>,
    /// It took something on the command line for a command and could not read it.
    missed: bool,
    polls: u32,
}

/// How long the clock stands after CMD11, at the least (SD 3.00, 4.2.4.2).
const SWITCH_STOP_US: u64 = 5_000;
/// How long the clock runs again before the next command (the same chapter). Asked earlier, this
/// card says it missed a command: stricter than the chip on the board, which says so now and then
/// whatever the wait.
const SWITCH_RUN_US: u64 = 1_000;
/// The 74 clocks of a power-up at 400 kHz.
const POWER_UP_CLOCKS_US: u64 = 185;

impl Default for IoCard {
    fn default() -> Self {
        Self::new(VENDOR, DEVICE)
    }
}

impl IoCard {
    pub fn new(vendor: u16, device: u16) -> Self {
        let [v0, v1] = vendor.to_le_bytes();
        let [d0, d1] = device.to_le_bytes();
        let mut card = Self {
            common: BTreeMap::new(),
            regs: BTreeMap::new(),
            queue: VecDeque::new(),
            log: Vec::new(),
            irq: false,
            ready_after: 0,
            flags: 0,
            never_switches: false,
            resets: 0,
            state: State::Idle,
            voltage: Voltage::High,
            since: 0,
            running: false,
            awake: false,
            switched: None,
            missed: false,
            polls: 0,
        };
        card.set_chain(&[0x20, 4, v0, v1, d0, d1, 0x21, 2, 0x0C, 0, 0x22, 4, 0, 8, 0, 0x32, 0xFF]);
        card.reset();
        card
    }

    /// Replaces the information structure.
    pub fn set_chain(&mut self, chain: &[u8]) {
        self.common.retain(|addr, _| *addr < 0x1000);
        self.common.extend(chain.iter().enumerate().map(|(i, b)| (0x1000 + i as u32, *b)));
    }

    /// The registers as after power-up. The voltage stays: only power takes it back.
    fn reset(&mut self) {
        self.common.retain(|addr, _| *addr >= 0x1000);
        for (addr, value) in
            [(0x00, 0x43), (0x08, 0x03), (0x0A, 0x10), (0x12, 1), (0x13, 1), (0x14, 7), (0x15, 7)]
        {
            self.common.insert(addr, value);
        }
        self.common.insert(0x16, 1);
        (self.state, self.polls) = (State::Idle, 0);
        self.irq = false;
        self.resets += 1;
    }

    /// As another system left it: running at 1.8 V, its function enabled.
    pub fn left_running(&mut self) {
        (self.state, self.voltage) = (State::Selected, Voltage::Low);
        self.awake = true;
        self.common.insert(0x07, 2);
        self.common.insert(0x13, 7);
        self.common.insert(0x02, 2);
        self.common.insert(0x03, 2);
    }

    /// Its supply went away and came back.
    pub fn power_cycle(&mut self) {
        self.reset();
        (self.voltage, self.awake) = (Voltage::High, false);
        (self.switched, self.missed) = (None, false);
    }

    /// It may raise its interrupt on four data lines without a clock.
    pub fn asks_without_clock(&self) -> bool {
        self.common(0x16) & 2 != 0
    }

    pub fn common(&self, addr: u32) -> u8 {
        self.common.get(&addr).copied().unwrap_or(0)
    }

    pub fn selected(&self) -> bool {
        self.state == State::Selected
    }

    /// The highest clock its mode allows.
    pub fn max_hz(&self) -> u32 {
        match self.common(0x13) >> 1 & 7 {
            0 => 25_000_000,
            1 => 50_000_000,
            2 => 100_000_000,
            _ => 208_000_000,
        }
    }

    /// Host and card signal at the same voltage. A card at 1.8 V still hears a slow host at 3.3 V:
    /// that is how a system that starts over finds it.
    pub fn voltage_ok(&self, low: bool, hz: u32) -> bool {
        match self.voltage {
            Voltage::High => !low,
            Voltage::Switching => false,
            Voltage::Low => low || hz <= 400_000,
        }
    }

    /// The clock line at `now`: it runs or stands, at 1.8 V or not. After CMD11 the card waits until
    /// it stood long enough and runs again at 1.8 V.
    pub fn clock(&mut self, now: u64, runs: bool, low: bool) {
        if runs == self.running {
            return;
        }
        let lasted = now - self.since;
        if runs && self.voltage == Voltage::Switching {
            if lasted >= SWITCH_STOP_US && low && !self.never_switches {
                self.voltage = Voltage::Low;
                self.switched = Some(now);
            }
        } else if !runs {
            self.awake |= lasted >= POWER_UP_CLOCKS_US;
        }
        (self.running, self.since) = (runs, now);
    }

    /// A command begins at `now`; `true` = its power-up is over: it had its clocks.
    pub fn awake(&mut self, now: u64) -> bool {
        self.missed |= self.switched.take().is_some_and(|at| now - at < SWITCH_RUN_US);
        self.awake |= self.running && now - self.since >= POWER_UP_CLOCKS_US;
        self.awake
    }

    /// It holds the command line low, so every response ends in the middle of nothing.
    pub fn holds_lines(&self) -> bool {
        self.voltage == Voltage::Switching
    }

    /// The level of DAT0: the card holds it low from CMD11 until the switch is done.
    pub fn dat0(&self) -> bool {
        self.voltage != Voltage::Switching
    }

    /// Width, mode and sampling as the card was set.
    pub fn bus_ok(&self, width: u8, uhs: u32, high: bool) -> bool {
        let wide = if self.common(0x07) & 3 == 2 { 4 } else { 1 };
        let mode = self.common(0x13) >> 1 & 7;
        let host = match self.voltage {
            Voltage::Low => uhs >> 16 == u32::from(mode),
            _ => uhs == 0,
        };
        width == wide && host && high == (mode != 0)
    }

    /// The bytes a CMD53 moves.
    pub fn bytes_of(&self, arg: u32) -> usize {
        let n = (arg & 0x1FF) as usize;
        if arg & (1 << 27) == 0 {
            return if n == 0 { 512 } else { n };
        }
        let fbr = 0x100 * (arg >> 28 & 7) + 0x10;
        n * usize::from(u16::from_le_bytes([self.common(fbr), self.common(fbr + 1)]))
    }

    /// Takes a command; `None` = it does not answer.
    pub fn command(&mut self, index: u8, arg: u32) -> Option<u32> {
        match (index, self.state) {
            // An I/O card ignores CMD0 but for its mode on the bus.
            (0, _) => Some(0),
            (5, State::Idle | State::Ready) => {
                let base = 0x10FF_FFFF & !(1 << 24);
                if arg == 0 {
                    return Some(base | 1 << 31);
                }
                self.polls += 1;
                if self.polls < 2 {
                    return Some(base);
                }
                self.state = State::Ready;
                let can = arg & (1 << 24) != 0 && self.voltage == Voltage::High;
                Some(base | 1 << 31 | u32::from(can) << 24)
            }
            (11, State::Ready) if self.voltage == Voltage::High => {
                self.voltage = Voltage::Switching;
                Some(0x1E00)
            }
            (3, State::Ready) => {
                self.state = State::Standby;
                let before = if std::mem::take(&mut self.missed) { 0xC000 } else { 0 };
                Some(0x0001_0000 | before)
            }
            (7, State::Standby) if arg >> 16 == 1 => {
                self.state = State::Selected;
                Some(0x1E00)
            }
            (52, State::Selected) => Some(self.direct(arg)),
            (53, State::Selected) => Some(self.extended(arg)),
            _ => None,
        }
    }

    fn enabled(&self, func: u8) -> bool {
        func == 0 || (func == 1 && self.common(0x02) & 2 != 0)
    }

    /// The R5 flags of an access.
    fn flags_of(&mut self, func: u8) -> u32 {
        let own = if self.enabled(func) { 0x1000 } else { 0x0200 };
        own | if func == 0 { 0 } else { std::mem::take(&mut self.flags) }
    }

    fn extended(&mut self, arg: u32) -> u32 {
        self.flags_of(Target::of(arg).func)
    }

    fn direct(&mut self, arg: u32) -> u32 {
        let Target { func, addr, .. } = Target::of(arg);
        let flags = self.flags_of(func);
        if flags & 0x0B00 != 0 {
            return flags;
        }
        let write = (arg >> 31 != 0).then_some(arg as u8);
        if let Some(value) = write {
            self.log.push(format!("W f{func} {addr:05x} {value:02x}"));
            self.put(func, addr, value);
        }
        let value = self.take(func, addr);
        if write.is_none() {
            self.log.push(format!("R f{func} {addr:05x} {value:02x}"));
        }
        flags | u32::from(value)
    }

    fn put(&mut self, func: u8, addr: u32, value: u8) {
        if func != 0 {
            self.regs.insert(addr, value);
            return;
        }
        let keep = match addr {
            0x02 | 0x04 | 0x07 | 0x110 | 0x111 => 0,
            0x06 if value & 8 != 0 => return self.reset(),
            0x13 | 0x16 => 1,
            // Everything else is the card's to say.
            _ => return,
        };
        let old = self.common(addr);
        self.common.insert(addr, value & !keep | old & keep);
        if addr == 0x02 {
            self.common.insert(0x03, 0);
            self.polls = 0;
        }
    }

    fn take(&mut self, func: u8, addr: u32) -> u8 {
        if func != 0 {
            return self.regs.get(&addr).copied().unwrap_or(0);
        }
        if addr == 0x03 {
            self.polls += 1;
            let up = if self.polls > self.ready_after { self.common(0x02) } else { 0 };
            self.common.insert(0x03, up);
        }
        self.common(addr)
    }

    /// The bytes of a read.
    pub fn load(&mut self, at: Target, len: usize) -> Vec<u8> {
        if at.fixed {
            return (0..len).map(|_| self.queue.pop_front().unwrap_or(0)).collect();
        }
        (0..len as u32).map(|i| self.take(at.func, at.addr + i)).collect()
    }

    /// The bytes of a write.
    pub fn store(&mut self, at: Target, bytes: &[u8]) {
        if at.fixed {
            self.queue.extend(bytes);
            return;
        }
        for (i, byte) in bytes.iter().enumerate() {
            self.put(at.func, at.addr + i as u32, *byte);
        }
    }
}
