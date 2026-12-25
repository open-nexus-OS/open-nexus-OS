// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A standard SDHCI controller (3.00, the parts the driver uses) plus, optionally, the K1's
//! vendor registers — accessed as the driver accesses it, aligned 32-bit words; anything
//! else fails the test. Commands and data phases complete the moment they are issued (the
//! model has no time of its own), but only when the host set up what the bus needs: power,
//! a running card clock, identification at 400 kHz, never a clock above the card's timing,
//! the width and the DDR/strobe mode the card was switched to, and on the K1 the PHY, the
//! pads, HS400 and the locked DLL. A violation fails as the bus would: no response, a CRC
//! error. How the bytes move is `ctrl/data.rs`.
//! OWNERS: @runtime @drivers

use std::collections::BTreeMap;

use storage_sdhci::k1;
use storage_sdhci::regs::*;

use super::card::{Phase, Reply, DATA, RECEIVE};
use super::io;
use super::{Event, Later, Machine};

mod data;

use data::{Dest, PioWrite};

pub struct Ctrl {
    pub version: u8,
    pub caps: u32,
    pub base_hz: u32,
    pub k1: bool,
    block: u32,
    arg: u32,
    resp: [u32; 4],
    host_ctrl: u32,
    clock: u32,
    status: u32,
    enable: u32,
    signal: u32,
    host_ctrl2: u32,
    adma_error: u32,
    adma_addr: u32,
    vendor: BTreeMap<usize, u32>,
    /// A PIO read in progress: the bytes, how far the driver read, the blocks it gets.
    pio: Option<(Vec<u8>, usize, u16)>,
    /// A PIO write in progress (TASK-0246B P1).
    pio_write: Option<PioWrite>,
}

impl Ctrl {
    pub fn new(version: u8, caps: u32, base_hz: u32, k1: bool) -> Self {
        Self {
            version,
            caps,
            base_hz,
            k1,
            block: 0,
            arg: 0,
            resp: [0; 4],
            host_ctrl: 0,
            clock: 0,
            status: 0,
            enable: 0,
            signal: 0,
            host_ctrl2: 0,
            adma_error: 0,
            adma_addr: 0,
            vendor: BTreeMap::new(),
            pio: None,
            pio_write: None,
        }
    }

    /// A full reset: every standard register to its default; the vendor ones keep their
    /// values (the worst case for stale mode bits).
    fn reset_all(&mut self) {
        let vendor = std::mem::take(&mut self.vendor);
        *self = Self { vendor, ..Self::new(self.version, self.caps, self.base_hz, self.k1) };
    }

    fn vendor(&self, off: usize) -> u32 {
        self.vendor.get(&off).copied().unwrap_or(0)
    }

    /// An interrupt is pending on an enabled status bit; `card` = the card asks, `line` = only
    /// what drives the line counts.
    pub fn pending(&self, card: bool, line: bool) -> bool {
        let through = if line { self.enable & self.signal } else { self.enable };
        (self.status | if card { INT_CARD } else { 0 }) & through != 0
    }

    /// The bytes of a block.
    fn block_size(&self) -> usize {
        (self.block & 0xFFF) as usize
    }

    /// The UHS mode field.
    pub fn uhs(&self) -> u32 {
        self.host_ctrl2 & HC2_UHS_MASK
    }

    /// 1.8 V signalling is on.
    pub fn low_voltage(&self) -> bool {
        self.host_ctrl2 & HC2_1V8 != 0
    }

    /// High-speed sampling is on.
    pub fn high_speed(&self) -> bool {
        self.host_ctrl & HC1_HIGH_SPEED != 0
    }

    /// Whether the driver lets the line carry the status.
    pub fn signalled(&self) -> u32 {
        self.signal
    }

    /// The card clock the divider makes, or 0 when it is stopped.
    pub fn card_hz(&self) -> u32 {
        if self.clock & (CLK_INT_EN | CLK_CARD_EN) != CLK_INT_EN | CLK_CARD_EN {
            return 0;
        }
        let n = ((self.clock >> 8) & 0xFF) | (((self.clock >> 6) & 3) << 8);
        let divisor = if self.version >= SPEC_300 { 2 * n } else { 2 * ((self.clock >> 8) & 0xFF) };
        self.base_hz.checked_div(divisor).unwrap_or(self.base_hz)
    }

    pub fn width(&self) -> u8 {
        if self.host_ctrl & HC1_WIDTH_8 != 0 {
            8
        } else if self.host_ctrl & HC1_WIDTH_4 != 0 {
            4
        } else {
            1
        }
    }
}

fn r2_words(v: u128) -> [u32; 4] {
    [(v >> 8) as u32, (v >> 40) as u32, (v >> 72) as u32, ((v >> 104) as u32) & 0x00FF_FFFF]
}

impl Machine {
    pub(crate) fn latch(&mut self, bits: u32) {
        self.ctrl.status |= bits & self.ctrl.enable;
    }

    fn dll_locked(&self) -> bool {
        let (cfg, cfg1) = (self.ctrl.vendor(k1::PHY_DLLCFG), self.ctrl.vendor(k1::PHY_DLLCFG1));
        cfg & k1::DLL_ENABLE != 0
            && cfg & k1::DLL_FIELDS == k1::DLL_FIELDS_1
            && cfg1 & k1::DLL_REG1_MASK == k1::DLL_REG1
            && !self.faults.dll_never_locks
    }

    /// Power, a running and stable card clock, and on the K1 the PHY, the card mode and
    /// the pad clock: without them nobody answers.
    fn bus_up(&self) -> bool {
        let c = &self.ctrl;
        let k1_up = !c.k1
            || (c.vendor(k1::PHY_CTRL) & (k1::PHY_FUNC_EN | k1::PHY_PLL_LOCK) != 0
                && self.k1_card_mode()
                && c.vendor(k1::LEGACY_CTRL) & k1::GEN_PAD_CLK_ON != 0);
        c.host_ctrl & PWR_ON != 0 && c.card_hz() > 0 && !self.faults.clock_never_stable && k1_up
    }

    /// The vendor registers say what is on the bus: an MMC, whose clock is not forced, or none.
    fn k1_card_mode(&self) -> bool {
        let mmc = self.ctrl.vendor(k1::MMC_CTRL) & k1::MMC_CARD_MODE != 0;
        if self.io.is_some() {
            !mmc
        } else {
            mmc && !self.clock_forced()
        }
    }

    fn clock_forced(&self) -> bool {
        let forced = k1::OVERRIDE_CLK_OEN | k1::FORCE_CLK_ON;
        self.ctrl.vendor(k1::OP_EXT) & forced == forced
    }

    /// The clock line between two commands, as the SDIO card sees it. The K1 stops it by itself
    /// while nothing is sent; forced on it runs, also with the card clock's enable bit clear
    /// (`docs/board/measurements/2026-12-22-wifi-sdio/voltage-switch.txt`).
    fn clock_line(&mut self) {
        let c = &self.ctrl;
        let runs =
            if c.k1 { self.clock_forced() && c.clock & CLK_INT_EN != 0 } else { c.card_hz() > 0 };
        let (now, low) = (self.now, c.low_voltage());
        if let Some(card) = &mut self.io {
            card.clock(now, runs, low);
        }
    }

    /// The SDIO card's interrupt, if it reaches the controller: it needs a running clock, or both
    /// sides set to do without one.
    pub(crate) fn card_asks(&self) -> bool {
        let clockless = |card: &io::IoCard| {
            card.asks_without_clock() && self.ctrl.host_ctrl2 & HC2_ASYNC_INT != 0
        };
        let heard = |card: &io::IoCard| !self.ctrl.k1 || self.clock_forced() || clockless(card);
        self.io.as_ref().is_some_and(|card| card.irq && heard(card))
    }

    /// Host and card agree on the data bus: width, DDR with strobe, high-speed sampling, and
    /// on the K1 the HS400 mode, the strobe and the DLL, and the drive strength.
    fn data_bus_ok(&self) -> bool {
        let c = &self.ctrl;
        let (width, ddr, strobe) = self.card.bus();
        let hs400 = c.host_ctrl2 & HC2_UHS_MASK == HC2_UHS_HS400;
        let high_speed = c.host_ctrl & HC1_HIGH_SPEED != 0 || c.card_hz() <= 26_000_000;
        let k1_ok = !c.k1 || {
            let mmc = c.vendor(k1::MMC_CTRL);
            let pad = c.vendor(k1::PHY_PADCFG);
            let tx_int = c.vendor(k1::TX_CFG) & k1::TX_INT_CLK_SEL != 0;
            let drive = pad & k1::PHY_DRIVE_MASK == k1::PHY_DRIVE && pad & k1::RX_BIAS_CTRL != 0;
            let modes = if hs400 {
                mmc & (k1::MMC_HS400 | k1::ENHANCE_STROBE_EN)
                    == k1::MMC_HS400 | k1::ENHANCE_STROBE_EN
                    && self.dll_locked()
                    && !tx_int
            } else {
                mmc & (k1::MMC_HS400 | k1::ENHANCE_STROBE_EN) == 0 && tx_int
            };
            drive && modes
        };
        width == c.width() && ddr == hs400 && strobe == hs400 && high_speed && k1_ok
    }

    pub fn read(&mut self, off: usize) -> u32 {
        let c = &self.ctrl;
        match off {
            BLOCK => c.block,
            o if (RESPONSE..RESPONSE + 16).contains(&o) => c.resp[(o - RESPONSE) / 4],
            DATA_PORT => self.pio_read(),
            PRESENT => {
                let high = self.io.as_ref().is_some_and(|card| card.dat0());
                if high {
                    PS_DAT0
                } else {
                    0
                }
            }
            HOST_CTRL => c.host_ctrl,
            CLOCK => {
                let stable = c.clock & CLK_INT_EN != 0 && !self.faults.clock_never_stable;
                c.clock | if stable { CLK_INT_STABLE } else { 0 }
            }
            INT_STATUS => {
                self.catch_up();
                let c = &self.ctrl;
                let card = if self.card_asks() { INT_CARD & c.enable } else { 0 };
                c.status | card | if c.status & ERR_ALL != 0 { 1 << 15 } else { 0 }
            }
            INT_ENABLE => c.enable,
            INT_SIGNAL => c.signal,
            HOST_CTRL2 => c.host_ctrl2,
            CAPS => c.caps,
            ADMA_ERROR => c.adma_error,
            VERSION => u32::from(c.version) << 16,
            k1::PHY_DLLSTS if c.k1 => u32::from(self.dll_locked()),
            o if c.k1 && (0x100..0x200).contains(&o) => c.vendor(o),
            _ => panic!("read of a register the model does not have: 0x{off:x}"),
        }
    }

    pub fn write(&mut self, off: usize, v: u32) {
        match off {
            BLOCK => self.ctrl.block = v,
            ARGUMENT => self.ctrl.arg = v,
            XFER_CMD => self.issue(v),
            DATA_PORT => self.pio_write(v),
            HOST_CTRL => self.ctrl.host_ctrl = v,
            CLOCK if v & RESET_ALL != 0 => {
                self.ctrl.reset_all();
                self.clock_line();
                if self.faults.reset_never_clears {
                    self.ctrl.clock = RESET_ALL;
                }
            }
            CLOCK => {
                if v & RESET_DATA != 0 {
                    self.ctrl.pio = None;
                    self.ctrl.pio_write = None;
                }
                self.ctrl.clock = v & !(RESET_MASK | CLK_INT_STABLE);
                self.clock_line();
            }
            INT_STATUS => self.ctrl.status &= !v,
            INT_ENABLE => self.ctrl.enable = v,
            INT_SIGNAL => self.ctrl.signal = v,
            HOST_CTRL2 => self.ctrl.host_ctrl2 = v & 0xFFFF_0000,
            ADMA_ADDR => self.ctrl.adma_addr = v,
            ADMA_ADDR_HI => assert_eq!(v, 0, "32-bit descriptors only"),
            o if self.ctrl.k1 && (0x100..0x200).contains(&o) => {
                self.ctrl.vendor.insert(o, v);
                self.log.push(Event::Vendor(o, v));
                self.clock_line();
            }
            _ => panic!("write of a register the model does not have: 0x{off:x} = 0x{v:x}"),
        }
    }

    fn issue(&mut self, word: u32) {
        let (mode, cmd) = (word & 0xFFFF, word >> 16);
        let index = ((cmd >> 8) & 0x3F) as u8;
        let (resp, data) = (cmd & 3, cmd & CMD_DATA != 0);
        let arg = self.ctrl.arg;
        self.log.push(Event::Cmd(index, arg));
        if self.faults.never_complete == Some(index) {
            return;
        }
        let hz = self.ctrl.card_hz();
        if self.io.is_some() {
            return self.issue_io(index, arg, resp, mode, data);
        }
        let ident = matches!(index, 1..=3);
        if !self.bus_up() || (ident && hz > 400_000) || self.faults.silent == Some(index) {
            return self.latch(ERR_CMD_TIMEOUT);
        }
        if hz > self.card.max_hz() || self.faults.crc == Some(index) {
            return self.latch(ERR_CMD_CRC);
        }
        let (reply, phase) = self.card.command(index, arg);
        self.ctrl.resp = match (reply, resp) {
            (Reply::Silent, _) => return self.latch(ERR_CMD_TIMEOUT),
            (Reply::None, 0) => [0; 4],
            (Reply::R1(s), 2 | 3) => [self.inject(index, s), 0, 0, 0],
            (Reply::R3(ocr), 2) => [ocr, 0, 0, 0],
            (Reply::R2(v), 1) => r2_words(v),
            (reply, resp) => panic!("CMD{index}: response type {resp} for {reply:?}"),
        };
        self.latch(INT_CMD_COMPLETE);
        if resp == 3 {
            self.latch(INT_XFER_COMPLETE);
        }
        match (data, phase) {
            (false, None) => {}
            (true, None) => self.latch(ERR_DATA_TIMEOUT),
            (true, Some(phase)) => self.data_phase(mode, phase),
            (false, Some(phase)) => panic!("CMD{index} starts {phase:?} but carries no data flag"),
        }
    }

    /// A command to an SDIO card.
    fn issue_io(&mut self, index: u8, arg: u32, resp: u32, mode: u32, data: bool) {
        let hz = self.ctrl.card_hz();
        let (up, uhs, low) = (self.bus_up(), self.ctrl.uhs(), self.ctrl.low_voltage());
        let (width, high) = (self.ctrl.width(), self.ctrl.high_speed());
        let card = self.io.as_mut().expect("the function");
        if up && card.holds_lines() {
            return self.latch(ERR_CMD_END);
        }
        let up = up && card.awake(self.now);
        if !up || (!card.selected() && hz > 400_000) || self.faults.silent == Some(index) {
            return self.latch(ERR_CMD_TIMEOUT);
        }
        if hz > card.max_hz() || self.faults.crc == Some(index) || !card.voltage_ok(low, hz) {
            return self.latch(ERR_CMD_CRC);
        }
        let Some(reply) = card.command(index, arg) else { return self.latch(ERR_CMD_TIMEOUT) };
        assert_eq!(resp == 0, index == 0, "CMD{index}: a response, but for CMD0");
        assert_eq!(data, index == 53, "CMD{index}: data goes with CMD53 alone");
        self.ctrl.resp = [self.inject(index, reply), 0, 0, 0];
        self.latch(INT_CMD_COMPLETE);
        if index != 53 {
            return;
        }
        let card = self.io.as_mut().expect("the function");
        if self.ctrl.resp[0] & 0x0B00 != 0 {
            return self.latch(ERR_DATA_TIMEOUT);
        }
        if !card.bus_ok(width, uhs, high) {
            return self.latch(ERR_DATA_CRC);
        }
        if std::mem::take(&mut self.faults.data_timeout) {
            return self.latch(ERR_DATA_TIMEOUT);
        }
        let target = io::Target::of(arg);
        let (count, size) = ((self.ctrl.block >> 16) as u16, self.ctrl.block_size());
        assert_eq!(
            usize::from(count) * size,
            card.bytes_of(arg),
            "the block word is the command's"
        );
        assert!(mode & TM_BLOCK_COUNT != 0 && (count > 1) == (mode & TM_MULTI != 0));
        let (read, len) = (mode & TM_READ != 0, usize::from(count) * size);
        assert_eq!(read, arg >> 31 == 0, "the direction is the command's");
        let mut bytes = if read { card.load(target, len) } else { vec![0; len] };
        if mode & TM_DMA != 0 {
            self.adma(read, &mut bytes, len);
            if self.ctrl.status & ERR_ADMA != 0 {
                return;
            }
            if !read {
                self.io.as_mut().expect("the function").store(target, &bytes);
            }
            self.finish(0);
            if let Some(us) = self.faults.late_us.take() {
                self.ctrl.status &= !INT_XFER_COMPLETE;
                self.later.push((self.now + us, Later::Status(INT_XFER_COMPLETE)));
            }
            return;
        }
        bytes.resize(usize::from(count) * size.next_multiple_of(4), 0);
        if read {
            self.ctrl.pio = Some((bytes, 0, count));
            self.latch(INT_BUF_READ);
        } else {
            let dest = Dest::Io(target);
            self.ctrl.pio_write = Some(PioWrite { dest, bytes, pos: 0, blocks: count, count });
            self.latch(INT_BUF_WRITE);
        }
    }

    fn inject(&self, index: u8, status: u32) -> u32 {
        let mut s = status;
        if let Some((cmd, bits)) = self.faults.status_bits {
            if cmd == index {
                s |= bits;
            }
        }
        if let Some((cmd, state)) = self.faults.stuck_state {
            if cmd == index {
                s = (s & !(0xF << 9)) | (u32::from(state) << 9);
            }
        }
        s
    }

    fn data_phase(&mut self, mode: u32, phase: Phase) {
        let (count, size) = ((self.ctrl.block >> 16) as u16, self.ctrl.block & 0xFFF);
        assert_eq!(size, 512, "512-byte blocks");
        let read = mode & TM_READ != 0;
        assert!(mode & TM_BLOCK_COUNT != 0 && (count > 1) == (mode & TM_MULTI != 0));
        if std::mem::take(&mut self.faults.data_timeout) {
            return self.latch(ERR_DATA_TIMEOUT);
        }
        if !self.data_bus_ok() {
            return self.latch(ERR_DATA_CRC);
        }
        let mut bytes = match phase {
            Phase::ExtCsd => {
                assert!(read && count == 1);
                self.card.ext_csd.to_vec()
            }
            Phase::Read { lba, count: n } => {
                assert!(read && n == count);
                (lba..lba + u32::from(n)).flat_map(|l| self.card.read_sector(l)).collect()
            }
            Phase::Write { count: n, .. } => {
                assert!(!read && n == count);
                vec![0; usize::from(n) * 512]
            }
        };
        if read && self.faults.corrupt_wide && self.ctrl.width() > 1 {
            bytes.iter_mut().for_each(|b| *b ^= 0x5A);
        }
        let short = std::mem::take(&mut self.faults.short_by).min(count);
        let moved = count - short;
        if mode & TM_DMA != 0 {
            self.adma(read, &mut bytes, usize::from(moved) * 512);
            if self.ctrl.status & ERR_ADMA != 0 {
                return;
            }
            if let Phase::Write { lba, .. } = phase {
                for (i, s) in bytes.as_chunks::<512>().0.iter().take(usize::from(moved)).enumerate()
                {
                    self.card.written.insert(lba + i as u32, *s);
                }
            }
            self.finish(short);
        } else if let Phase::Write { lba, .. } = phase {
            // The driver fills the buffer word by word; each full block asks for the next.
            let bytes = vec![0; usize::from(moved) * 512];
            let dest = Dest::Sectors(lba);
            self.ctrl.pio_write = Some(PioWrite { dest, bytes, pos: 0, blocks: moved, count });
            if moved == 0 {
                self.ctrl.pio_write = None;
                self.finish(short);
            } else {
                self.latch(INT_BUF_WRITE);
            }
        } else {
            self.ctrl.pio = Some((bytes, 0, moved));
            self.latch(INT_BUF_READ);
        }
    }

    /// The transfer ended: the residual block count, the card back to transfer (unless it
    /// still owes blocks), transfer complete.
    fn finish(&mut self, short: u16) {
        self.ctrl.block = (self.ctrl.block & 0xFFFF) | (u32::from(short) << 16);
        if self.io.is_some() {
            // An SDIO function has no transfer state to return to.
        } else if short == 0 {
            self.card.phase_done();
        } else {
            assert!(matches!(self.card.state, DATA | RECEIVE));
        }
        self.latch(INT_XFER_COMPLETE);
    }
}
