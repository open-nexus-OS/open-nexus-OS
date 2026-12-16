// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one I2C controller and its transfer machine (RFC-0130), from the register fact sheet
//! (`build/agents/legwork-i2c-factsheet-0d-2026-12-14.md`, two-hands rule) and the measured
//! words (`i2c-regs.txt`). Byte mode, interrupt-driven: the driver writes one byte and its
//! control bits, the controller raises ITE (byte sent), IRF (byte received) or MSD (stop
//! done), the handler acknowledges the status it saw (W1C) and feeds it here. A transfer is
//! the device's access method spelled as I2C: address+W, the offset bytes, then either the
//! data bytes or a repeated start, address+R and the bytes read (NAK on the last), always
//! ending in a STOP. Nothing waits: the unit reset's hold, the recovery pulses and the
//! transfer's deadline are the caller's `Device` deadlines.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/controller.rs (read, write, NAK, arbitration loss, stuck bus)

use nexus_hal::Bus;

// Registers (window offsets).
pub const CR: usize = 0x00;
pub const SR: usize = 0x04;
pub const DBR: usize = 0x0c;
pub const LCR: usize = 0x10;
pub const WCR: usize = 0x14;
pub const RST_CYC: usize = 0x18;
pub const BMR: usize = 0x1c;

// CR bits.
pub const CR_START: u32 = 1 << 0;
pub const CR_STOP: u32 = 1 << 1;
pub const CR_ACKNAK: u32 = 1 << 2;
pub const CR_TB: u32 = 1 << 3;
pub const CR_MODE_FAST: u32 = 1 << 8;
pub const CR_UR: u32 = 1 << 10;
pub const CR_RSTREQ: u32 = 1 << 11;
pub const CR_SCLE: u32 = 1 << 13;
pub const CR_IUE: u32 = 1 << 14;
pub const CR_ALDIE: u32 = 1 << 18;
pub const CR_DTEIE: u32 = 1 << 19;
pub const CR_DRFIE: u32 = 1 << 20;
pub const CR_GCD: u32 = 1 << 21;
pub const CR_BEIE: u32 = 1 << 22;
pub const CR_MSDIE: u32 = 1 << 25;
pub const CR_MSDE: u32 = 1 << 26;

// SR bits.
pub const SR_ACKNAK: u32 = 1 << 14;
pub const SR_UB: u32 = 1 << 15;
pub const SR_IBB: u32 = 1 << 16;
pub const SR_ALD: u32 = 1 << 18;
pub const SR_ITE: u32 = 1 << 19;
pub const SR_IRF: u32 = 1 << 20;
pub const SR_BED: u32 = 1 << 22;
pub const SR_MSD: u32 = 1 << 26;
/// The write-1-to-clear part of the status (bits 31:18); 17:13 are live line state.
pub const SR_W1C: u32 = 0xfffc_0000;

/// The stock load-count word: standard SCL = FCLK/326, fast = FCLK/80 (96.7 / 393.8 kHz at the
/// measured 31.5 MHz) — the value the stock system writes on every unit reset.
pub const LCR_STOCK: u32 = 0x082c_469f;
/// The wait-count word the timing formulas assume (measured, = mainline's init value).
pub const WCR_STOCK: u32 = 0x142a;
/// Nine recovery pulses, SDA glitch fix bypassed (measured 0x89).
pub const RST_CYC_STOCK: u32 = 0x89;

/// The unit reset's hold before the bit is cleared (fact sheet: 5 us).
pub const UNIT_RESET_HOLD_NS: u64 = 5_000;
/// The wait after one recovery request (fact sheet: 20 us).
pub const RECOVERY_PULSE_NS: u64 = 20_000;
/// Recovery requests before a bus is declared stuck.
pub const RECOVERY_TRIES: u32 = 9;
/// A transfer's margin on top of its bit times (fact sheet: 100 ms).
pub const TRANSFER_MARGIN_NS: u64 = 100_000_000;
/// The longest offset an access method sends (a 16-bit EEPROM address).
pub const OFFSET_BYTES_MAX: usize = 2;

/// The bus speed the tree's `clock-frequency` selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Standard,
    Fast,
}

impl Speed {
    /// From `clock-frequency`: up to 100 kHz standard, up to 400 kHz fast; above is refused
    /// (high-speed mode is not supported).
    pub const fn from_hz(hz: u32) -> Option<Speed> {
        match hz {
            0 => None,
            1..=100_000 => Some(Speed::Standard),
            100_001..=400_000 => Some(Speed::Fast),
            _ => None,
        }
    }

    const fn hz(self) -> u64 {
        match self {
            Speed::Standard => 100_000,
            Speed::Fast => 400_000,
        }
    }
}

/// One transfer as the device's access method spells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    /// The 7-bit address.
    pub addr: u8,
    /// The offset bytes sent first (most significant first), `offset_len` of them.
    pub offset: [u8; OFFSET_BYTES_MAX],
    pub offset_len: u8,
    /// `true`: after the offset, a repeated start and `count` bytes read; `false`: `count`
    /// bytes of the caller's buffer written.
    pub read: bool,
    pub count: u16,
}

/// How a transfer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The address or a byte was not acknowledged.
    Nak,
    /// Arbitration lost or a bus error without a NAK.
    Io,
}

/// What the caller does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Wait for the controller's interrupt (the transfer's deadline stays armed).
    AwaitIrq,
    /// The transfer ended; the controller is idle (after an error it needs `reset`).
    Ended(Outcome),
    /// Call `on_deadline` after `ns` (a reset hold or a recovery pulse).
    Hold { ns: u64 },
    /// Recovery ended: `true` = the bus is free and the unit initialised, `false` = stuck.
    Recovered(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    AddrWrite,
    Offset(u8),
    WriteData(u16),
    AddrRead,
    ReadData(u16),
    AwaitStop(Outcome),
    ResetHold,
    Recover(u32),
}

/// One controller.
#[derive(Debug)]
pub struct Controller {
    base_cr: u32,
    speed: Speed,
    phase: Phase,
    transfer: Option<Transfer>,
}

impl Controller {
    pub const fn new(speed: Speed) -> Self {
        let mut base_cr = CR_IUE | CR_SCLE | CR_GCD | CR_MSDE | CR_MSDIE | CR_BEIE | CR_ALDIE;
        base_cr |= CR_DRFIE;
        if matches!(speed, Speed::Fast) {
            base_cr |= CR_MODE_FAST;
        }
        Controller { base_cr, speed, phase: Phase::Idle, transfer: None }
    }

    /// The control word between transfers: unit enabled, interrupts of a transfer enabled.
    pub const fn base_cr(&self) -> u32 {
        self.base_cr
    }

    /// `true` when no transfer, reset or recovery is in progress.
    pub const fn idle(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }

    /// The deadline of `t`: nine bit times per byte (address and offset included) plus the
    /// margin.
    pub fn deadline_ns(&self, t: &Transfer) -> u64 {
        let bytes = 2 + u64::from(t.offset_len) + u64::from(t.count);
        bytes * 9 * 1_000_000_000 / self.speed.hz() + TRANSFER_MARGIN_NS
    }

    /// Unit reset: the reset bit set; `on_deadline` after the hold finishes it and initialises
    /// the timing words (written on every reset, as the stock system does).
    pub fn reset<B: Bus>(&mut self, bus: &B) -> Step {
        bus.write(CR, CR_UR);
        self.phase = Phase::ResetHold;
        self.transfer = None;
        Step::Hold { ns: UNIT_RESET_HOLD_NS }
    }

    /// Begin `t` (the controller must be idle). A bus whose lines are held low is recovered
    /// first: the caller sees `Hold` steps and then `Recovered`, and starts `t` again.
    pub fn start<B: Bus>(&mut self, bus: &B, t: Transfer, data: &[u8]) -> Step {
        if !self.idle() || usize::from(t.offset_len) > OFFSET_BYTES_MAX {
            return Step::Ended(Outcome::Io);
        }
        if bus.read(BMR) & 0b11 != 0b11 {
            return self.recover(bus);
        }
        if !t.read && data.len() < usize::from(t.count) {
            return Step::Ended(Outcome::Io);
        }
        bus.write(SR, SR_W1C);
        self.transfer = Some(t);
        self.phase = Phase::AddrWrite;
        // A read without an offset starts with the read address directly.
        if t.read && t.offset_len == 0 {
            self.phase = Phase::AddrRead;
            return self.send(bus, (t.addr << 1) | 1, CR_START);
        }
        self.send(bus, t.addr << 1, CR_START)
    }

    /// The interrupt fired: `status` is what the handler read from SR (and wrote back to
    /// acknowledge). Read bytes land in `buf`; written bytes come from `data`.
    pub fn on_irq<B: Bus>(&mut self, bus: &B, status: u32, data: &[u8], buf: &mut [u8]) -> Step {
        let Some(t) = self.transfer else { return Step::AwaitIrq };
        if let Phase::AwaitStop(outcome) = self.phase {
            if status & SR_MSD != 0 {
                return self.finish(bus, outcome);
            }
            return Step::AwaitIrq;
        }
        if status & SR_ALD != 0 {
            return self.finish(bus, Outcome::Io);
        }
        if status & SR_BED != 0 || (status & SR_ITE != 0 && status & SR_ACKNAK != 0) {
            let outcome = if status & SR_ACKNAK != 0 { Outcome::Nak } else { Outcome::Io };
            return self.stop_then(bus, status, outcome);
        }
        match self.phase {
            Phase::AddrWrite | Phase::Offset(_) if status & SR_ITE != 0 => {
                let sent = match self.phase {
                    Phase::Offset(n) => n + 1,
                    _ => 0,
                };
                if sent < t.offset_len {
                    self.phase = Phase::Offset(sent);
                    return self.send(bus, t.offset[usize::from(sent)], 0);
                }
                if t.read {
                    self.phase = Phase::AddrRead;
                    return self.send(bus, (t.addr << 1) | 1, CR_START);
                }
                self.next_write(bus, t, 0, data, status)
            }
            Phase::WriteData(n) if status & SR_ITE != 0 => {
                self.next_write(bus, t, n + 1, data, status)
            }
            Phase::AddrRead if status & SR_ITE != 0 => {
                self.phase = Phase::ReadData(0);
                bus.write(CR, self.base_cr | CR_TB | last_read_bits(t.count, 0));
                Step::AwaitIrq
            }
            Phase::ReadData(n) if status & SR_IRF != 0 => {
                let byte = (bus.read(DBR) & 0xff) as u8;
                match buf.get_mut(usize::from(n)) {
                    Some(slot) => *slot = byte,
                    None => return self.stop_then(bus, status, Outcome::Io),
                }
                let got = n + 1;
                if got >= t.count {
                    self.phase = Phase::AwaitStop(Outcome::Done);
                    if status & SR_MSD != 0 {
                        return self.finish(bus, Outcome::Done);
                    }
                    return Step::AwaitIrq;
                }
                self.phase = Phase::ReadData(got);
                bus.write(CR, self.base_cr | CR_TB | last_read_bits(t.count, got));
                Step::AwaitIrq
            }
            _ => Step::AwaitIrq,
        }
    }

    /// A hold the machine asked for has elapsed.
    pub fn on_deadline<B: Bus>(&mut self, bus: &B) -> Step {
        match self.phase {
            Phase::ResetHold => {
                self.init(bus);
                self.phase = Phase::Idle;
                Step::Recovered(bus.read(BMR) & 0b11 == 0b11)
            }
            Phase::Recover(tries) => {
                if bus.read(BMR) & 0b01 != 0 {
                    self.init(bus);
                    self.phase = Phase::Idle;
                    return Step::Recovered(true);
                }
                if tries >= RECOVERY_TRIES {
                    self.init(bus);
                    self.phase = Phase::Idle;
                    return Step::Recovered(false);
                }
                bus.write(RST_CYC, RST_CYC_STOCK);
                bus.write(CR, CR_RSTREQ);
                self.phase = Phase::Recover(tries + 1);
                Step::Hold { ns: RECOVERY_PULSE_NS }
            }
            _ => Step::AwaitIrq,
        }
    }

    /// The transfer's deadline expired: the transfer ends as `Io`, the unit is reset.
    pub fn on_timeout<B: Bus>(&mut self, bus: &B) -> Step {
        if self.transfer.is_none() {
            return Step::AwaitIrq;
        }
        self.reset(bus)
    }

    fn init<B: Bus>(&self, bus: &B) {
        bus.write(CR, 0);
        bus.write(LCR, LCR_STOCK);
        bus.write(WCR, WCR_STOCK);
        bus.write(RST_CYC, RST_CYC_STOCK);
        bus.write(SR, SR_W1C);
        bus.write(CR, self.base_cr);
    }

    fn recover<B: Bus>(&mut self, bus: &B) -> Step {
        bus.write(CR, CR_UR);
        self.phase = Phase::Recover(0);
        Step::Hold { ns: UNIT_RESET_HOLD_NS }
    }

    fn send<B: Bus>(&mut self, bus: &B, byte: u8, extra: u32) -> Step {
        bus.write(DBR, u32::from(byte));
        bus.write(CR, self.base_cr | CR_DTEIE | CR_TB | extra);
        Step::AwaitIrq
    }

    /// The byte after `n - 1` was acknowledged (`status`): send byte `n`, or — all sent — end
    /// at the STOP, which may have come with the same status.
    fn next_write<B: Bus>(
        &mut self,
        bus: &B,
        t: Transfer,
        n: u16,
        data: &[u8],
        status: u32,
    ) -> Step {
        if n >= t.count {
            if status & SR_MSD != 0 {
                return self.finish(bus, Outcome::Done);
            }
            self.phase = Phase::AwaitStop(Outcome::Done);
            return Step::AwaitIrq;
        }
        let Some(byte) = data.get(usize::from(n)) else {
            return self.finish(bus, Outcome::Io);
        };
        self.phase = Phase::WriteData(n);
        let stop = if n + 1 == t.count { CR_STOP } else { 0 };
        self.send(bus, *byte, stop)
    }

    /// An error mid-transfer: ask for a STOP and end when the controller reports it (or at
    /// once if it already did).
    fn stop_then<B: Bus>(&mut self, bus: &B, status: u32, outcome: Outcome) -> Step {
        if status & SR_MSD != 0 {
            return self.finish(bus, outcome);
        }
        bus.write(CR, self.base_cr | CR_STOP | CR_TB);
        self.phase = Phase::AwaitStop(outcome);
        Step::AwaitIrq
    }

    fn finish<B: Bus>(&mut self, bus: &B, outcome: Outcome) -> Step {
        self.transfer = None;
        bus.write(CR, self.base_cr);
        self.phase = Phase::Idle;
        Step::Ended(outcome)
    }
}

/// The control bits of the byte read at `index` of `count`: the last one is NAK'd and stops.
const fn last_read_bits(count: u16, index: u16) -> u32 {
    if index + 1 >= count {
        CR_STOP | CR_ACKNAK
    } else {
        0
    }
}
