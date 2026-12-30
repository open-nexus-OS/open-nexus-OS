// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The chip on the host, as far as its host side was recorded: the register window and what it
//! takes before the power is on, the power-on's own bits, the firmware's way in with the page count
//! of the transmit side, the receive queue with its interrupt, a firmware that answers a command it
//! is asked about, and a scan that hears what the test puts on the air, stop by stop as the test
//! lets its time pass. It answers what was measured and asserts what the chip cannot forgive.

/// What it hears.
mod air;
/// What it does in a network.
mod network;
/// What the radio's registers answer.
mod radio;

pub use air::{Heard, ScanEnds};
pub use network::Aired;
pub use radio::Radio;

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use nexus_abi::SharedMem;
use nexus_driverkit::sdio::host::{At, Card, Fail};
use nexus_driverkit::sdio::model::ModelCard;
use nexus_driverkit::sdio::ops::Status;
use nexus_driverkit::shared_ring::HostMem;
use sha2::{Digest, Sha256};

use crate::channel::RX_BYTES;
use crate::download::State;
use crate::regs::*;
use crate::transmit;
use crate::wire;

/// A register written: bits, address, value.
pub type Write = (u32, u32, u32);

/// One transmit as the bus carried it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sent {
    pub addr: u32,
    pub on_bus: u32,
    /// The descriptor's first and third word.
    pub word0: u32,
    pub word2: u32,
}

/// From here on the registers are the radio's.
const RADIO: u32 = 0x1_0000;

/// The calibration unit's registers.
const CALIBRATION: u32 = 0x1_8000;
const CALIBRATION_END: u32 = 0x1_9000;

/// The bit of the interface's control with which a long write says what was filled up.
const SAYS_WHAT_IS_FILLED: u8 = 0x20;

/// The firmware's number for an error of the chip's DMA part.
pub const HALT_DMA: u32 = 0x1000;

/// Pages of 64 bytes the transmit side has while an image comes in.
const PAGES: u32 = 640;

/// See the module.
pub struct Chip {
    /// Every register written, in order.
    pub writes: Vec<Write>,
    /// Every transmit, in order.
    pub sent: Vec<Sent>,
    /// The digest over the firmware's bytes, taken when the last one came.
    pub taken: Option<[u8; 32]>,
    /// What the chip says once the image is complete.
    pub verdict: State,
    /// Pages it works off between two looks at the count.
    pub drains: u32,
    /// Accesses so far.
    pub accesses: u32,
    /// Accesses until the function stops to answer.
    pub dies_after: Option<u32>,
    /// What the firmware says to a command that asks how it went; `None` = nothing.
    pub result: Option<u8>,
    /// From the first key on it says nothing to any command before [`Chip::keys_done`].
    pub keys_take_long: bool,
    /// What it did not say yet.
    kept: Vec<[u8; 12]>,
    /// The commands the running firmware got: head and body.
    pub commands: Vec<Vec<u8>>,
    /// The firmware stopped, and its number for why.
    pub halted: Option<u32>,
    /// It stops at the command after this many.
    pub halts_after: Option<usize>,
    /// What the chip says waits, in place of what does.
    pub claims: Option<u32>,
    /// The access points in reach.
    pub air: Vec<Heard>,
    /// How a scan ends.
    pub scan_ends: ScanEnds,
    /// Channel and stay of each stop of the last scan.
    pub stops: Vec<(u8, u8)>,
    /// It has reasons of their own for a stop on the network's channel; if not, it says of it what
    /// it says of every stop.
    pub names_home: bool,
    pub radio: Radio,
    /// The frames it was given to send.
    pub aired: Vec<Aired>,
    /// They leave as soon as they are there; if not, they keep their pages until
    /// [`Chip::frames_left`].
    pub frames_leave: bool,
    network: network::Network,
    playing: air::Playing,
    waiting: Vec<u8>,
    /// What waited when the host last asked: a read takes that much, later packets stay.
    said: usize,
    line: bool,
    words: BTreeMap<u32, u32>,
    local: BTreeMap<u32, u8>,
    used: u32,
    expected: usize,
    digest: Sha256,
    ns: u64,
    mem: Option<Arc<HostMem>>,
}

impl Default for Chip {
    /// A chip its host just reset: cut B, the supply good, the buffers ready when asked.
    fn default() -> Self {
        let mut chip = Self {
            writes: Vec::new(),
            sent: Vec::new(),
            taken: None,
            verdict: State::Ready,
            drains: PAGES,
            accesses: 0,
            dies_after: None,
            result: Some(0),
            keys_take_long: false,
            kept: Vec::new(),
            commands: Vec::new(),
            halted: None,
            halts_after: None,
            claims: None,
            air: Vec::new(),
            scan_ends: ScanEnds::Well,
            stops: Vec::new(),
            names_home: true,
            radio: Radio::new(1, 1),
            aired: Vec::new(),
            frames_leave: true,
            network: network::Network::default(),
            playing: air::Playing::default(),
            waiting: Vec::new(),
            said: 0,
            line: false,
            words: BTreeMap::new(),
            local: BTreeMap::new(),
            used: 0,
            expected: 0,
            digest: Sha256::new(),
            ns: 0,
            mem: None,
        };
        chip.radio.holds(true);
        chip.set(SYS_CFG1, 0x1000);
        chip.set(SYS_PW_CTRL, RDY_SYSPWR | EN_WLON | AFSM_WLSUS_EN);
        chip.set(WDE_INI_STATUS, DLE_INI_RDY);
        chip.set(PLE_INI_STATUS, DLE_INI_RDY);
        chip
    }
}

impl Chip {
    /// Puts `value` into a register.
    pub fn set(&mut self, reg: u32, value: u32) {
        self.words.insert(reg & !3, value);
    }

    /// A register's value. One of the radio nobody wrote yet holds a number made up.
    pub fn get(&self, reg: u32) -> u32 {
        let reg = reg & !3;
        let unknown = || if reg >= RADIO { self.radio.unknown(reg) } else { 0 };
        self.words.get(&reg).copied().unwrap_or_else(unknown)
    }

    /// What a register reads.
    fn reads(&self, reg: u32) -> u32 {
        let stored = self.get(reg);
        match (reg & !3, self.halted) {
            (HALT_C2H_CTRL, halted) => u32::from(halted.is_some()),
            (HALT_C2H, Some(why)) => why,
            // The firmware takes the baseband's release away as it stops.
            (CALIBRATION..CALIBRATION_END, Some(_)) => 0,
            (reg, _) => self.radio.answers(reg, stored).unwrap_or(stored),
        }
    }

    /// Puts a packet of `kind` (10 = an event) into the receive queue.
    pub fn receive(&mut self, kind: u32, packet: &[u8]) {
        let mut head = [0; 16];
        head[..4].copy_from_slice(&(packet.len() as u32 | kind << 24).to_le_bytes());
        self.waiting.resize(self.waiting.len().next_multiple_of(8), 0);
        self.waiting.extend_from_slice(&head);
        self.waiting.extend_from_slice(packet);
    }

    /// The bytes in the receive queue.
    pub fn waits(&self) -> usize {
        self.waiting.len()
    }

    /// The reasons of the interrupt, whether they are let through or not.
    fn reasons(&self) -> u32 {
        let waits = (!self.waiting.is_empty() || self.claims.is_some()) && self.said == 0;
        u32::from(waits) | u32::from(self.halted.is_some()) << 16
    }

    /// A command to the running firmware; asked how it went, it says so.
    fn command(&mut self, packet: &[u8]) {
        if self.halts_after == Some(self.commands.len()) {
            self.halted = Some(HALT_DMA);
        }
        if self.halted.is_some() {
            return;
        }
        self.commands.push(packet.to_vec());
        self.scan_command(packet);
        self.network_command(packet);
        let Some(result) = self.result.filter(|_| packet[5] >> 7 != 0) else { return };
        let (id, function, sequence) = (packet[0], packet[1], packet[3]);
        // Category 1, class 0, function 1: carried out.
        let event = [0x01, 0x01, 0, 0, 12, 0, 0, 0, id, function, result, sequence];
        if self.keys_take_long && self.holds_a_key() {
            self.kept.push(event);
        } else {
            self.receive(10, &event);
        }
    }

    /// The keys are in place: it says so, and answers at once again.
    pub fn keys_done(&mut self) {
        self.keys_take_long = false;
        for event in core::mem::take(&mut self.kept) {
            self.receive(10, &event);
        }
    }

    fn powered(&self) -> bool {
        self.get(IC_PWR_STATE) & WLMAC_PWR_STE_MASK != 0
    }

    fn touch(&mut self) -> Result<(), Fail> {
        self.ns += 10_000;
        self.accesses += 1;
        match self.dies_after {
            Some(after) if self.accesses > after => Err(Fail { status: Status::Timeout, aux: 0 }),
            _ => Ok(()),
        }
    }

    /// CMD53: silence before the power is on.
    fn answers(&mut self) -> Result<(), Fail> {
        self.touch()?;
        if self.powered() {
            Ok(())
        } else {
            Err(Fail { status: Status::Timeout, aux: 0 })
        }
    }

    fn local32(&self, addr: u32) -> u32 {
        let byte = |i: u32| u32::from(self.local.get(&(addr + i)).copied().unwrap_or(0)) << (8 * i);
        (0..4).fold(0, |word, i| word | byte(i))
    }

    fn local_write(&mut self, addr: u32, bytes: &[u8]) {
        for (at, byte) in (addr..).zip(bytes) {
            self.local.insert(at, *byte);
        }
        if (addr..addr + bytes.len() as u32).contains(&0x1048) {
            self.window();
        }
    }

    /// The window's command: the access behind it happens at once.
    fn window(&mut self) {
        let addr = self.local32(0x1040);
        assert_eq!(addr >> 31, 1, "the window was started without its start bit");
        let reg = addr & 0xF_FFFF;
        let shift = 8 * (reg & 3);
        let data = self.local32(0x1044);
        let bits = match self.local.get(&0x1048) {
            Some(4) => 8,
            Some(5) => 16,
            Some(6) => 32,
            Some(8) => {
                let value = self.reads(reg) >> shift;
                return self.local_write(0x1044, &value.to_le_bytes());
            }
            other => panic!("the window knows no command {other:?}"),
        };
        assert!(shift + bits <= 32, "an access across two registers");
        let mask = (u32::MAX >> (32 - bits)) << shift;
        let value = data & (mask >> shift);
        self.writes.push((bits, reg, value));
        self.store(reg & !3, self.get(reg) & !mask | value << shift);
    }

    fn write_direct(&mut self, reg: u32, value: u32) {
        self.writes.push((32, reg, value));
        self.store(reg, value);
    }

    /// The bits that do something.
    fn store(&mut self, reg: u32, value: u32) {
        self.radio.wrote(reg, value);
        let value = match reg {
            SYS_PW_CTRL if value & (APFN_ONMAC | EN_WLON) == APFN_ONMAC | EN_WLON => {
                self.set(IC_PWR_STATE, 1 << 8);
                value & !APFN_ONMAC
            }
            WLAN_XTAL_SI_CTRL => value & !WL_XTAL_SI_CMD_POLL,
            // Units that say when they are ready, and memories that empty themselves.
            SS_CTRL if value & SS_EN != 0 => value | SS_INIT_DONE,
            ADDR_CAM_CTRL => value & !ADDR_CAM_CLR,
            RESPBA_CAM_CTRL => value & !BACAM_RST_MASK,
            PLATFORM_ENABLE if value & WCPU_EN != 0 && self.get(reg) & WCPU_EN == 0 => {
                let control = self.get(WCPU_FW_CTRL);
                if control & WCPU_FWDL_EN != 0 {
                    self.set(WCPU_FW_CTRL, control | H2C_PATH_RDY | 1 << FWDL_STS_SHIFT);
                }
                value
            }
            _ => value,
        };
        self.set(reg, value);
    }

    fn state(&mut self, state: State) {
        let bits = match state {
            State::Initial => 0,
            State::Ongoing => 1,
            State::ChecksumFail => 2,
            State::SecurityFail => 3,
            State::AnotherCut => 4,
            State::Unknown(other) => other.into(),
            State::Taken => 6,
            State::Ready => 7,
        };
        let control = self.get(WCPU_FW_CTRL) & !FWDL_STS_MASK;
        self.set(WCPU_FW_CTRL, control | bits << FWDL_STS_SHIFT);
    }

    /// One transmit: an address with the length, a descriptor, the packet.
    fn transmit(&mut self, addr: u32, bytes: &[u8]) {
        let word =
            |at: usize| bytes[at..].first_chunk::<4>().map_or(0, |raw| u32::from_le_bytes(*raw));
        let (word0, word2) = (word(0), word(8));
        self.sent.push(Sent { addr, on_bus: bytes.len() as u32, word0, word2 });
        assert_eq!(addr >> 12 & 0xF, word0 >> 16 & 0xF, "address and descriptor name one channel");
        // A frame has the long form of the words before it.
        let is_frame = word0 >> 22 & 1 != 0;
        let head = if is_frame { transmit::HEAD } else { wire::TX_HEAD };
        let len = head + (word2 & 0x3FFF) as usize;
        assert_eq!(bytes.len(), wire::bus_len(len), "the bus's length for {len} bytes");
        let control = self.local.get(&0x1001).copied().unwrap_or(0);
        if control & SAYS_WHAT_IS_FILLED == 0 {
            assert_eq!(addr & 0xFFF, len.div_ceil(8) as u32, "the address carries the length");
        } else if !self.fills(addr & 0xFFF, len, bytes.len()) {
            return;
        }
        if is_frame {
            return self.frame(bytes, len);
        }
        self.used += (len as u32).div_ceil(64);
        assert!(self.used <= PAGES, "the chip's pages overran");
        let packet = &bytes[wire::TX_HEAD..len];
        if self.taken.is_some() {
            return self.command(packet);
        }
        if word0 >> 20 & 1 == 0 {
            // The image's header behind the command's 8 bytes: how much follows.
            let sections = usize::from(packet[8 + 25]);
            let sum = |i: usize| {
                let at = wire::TX_HEAD + 8 + 32 + 16 * i + 4;
                (word(at) & 0xFF_FFFF) as usize + if word(at) >> 28 & 1 != 0 { 8 } else { 0 }
            };
            self.expected = (0..sections).map(sum).sum();
            self.set(WCPU_FW_CTRL, self.get(WCPU_FW_CTRL) | FWDL_PATH_RDY);
            return;
        }
        assert_ne!(self.get(WCPU_FW_CTRL) & FWDL_PATH_RDY, 0, "a packet before the way is ready");
        self.digest.update(packet);
        assert!(packet.len() <= self.expected, "more than the header said");
        self.expected -= packet.len();
        if self.expected == 0 {
            self.taken = Some(self.digest.finalize_reset().into());
            self.state(self.verdict);
        }
    }
}

impl Card for Chip {
    fn byte(&mut self, at: At, write: Option<u8>, _back: bool) -> Result<u8, Fail> {
        self.touch()?;
        assert!((0x1000..0x2000).contains(&at.addr), "CMD52 beside the bus interface");
        if let Some(value) = write {
            self.local_write(at.addr, &[value]);
        }
        Ok(self.local.get(&at.addr).copied().unwrap_or(0))
    }

    fn read(&mut self, at: At, len: u32) -> Result<u32, Fail> {
        self.answers()?;
        assert_eq!(len, 4, "a register is read whole");
        Ok(match at.addr {
            0x1110 => {
                self.used = self.used.saturating_sub(self.drains);
                let running = self.taken.is_some();
                0x20 << 16 | if running { self.frame_pages() } else { PAGES - self.used }
            }
            0x1104 => self.reasons(),
            0x1108 => {
                assert_eq!(self.said, 0, "a length while the last one is not read");
                self.said = self.waiting.len();
                self.claims.unwrap_or(self.said as u32)
            }
            0x1000..0x2000 => self.local32(at.addr),
            reg => self.reads(reg),
        })
    }

    fn write(&mut self, at: At, len: u32, value: u32) -> Result<(), Fail> {
        self.answers()?;
        assert_eq!(len, 4, "a shorter write goes through the window");
        match at.addr {
            0x1000..0x2000 => self.local_write(at.addr, &value.to_le_bytes()),
            reg => self.write_direct(reg, value),
        }
        Ok(())
    }

    fn read_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail> {
        self.answers()?;
        assert!(at.addr == 0x1F00 && !at.fixed, "bulk beside the receive queue");
        // All that was said, or a part of it: the queue goes on behind it.
        let part = self.said.min(RX_BYTES as usize);
        assert_eq!(len as usize, wire::read_len(part), "the read is as long as was said");
        let later = self.waiting.len().min(part.next_multiple_of(8));
        let later = self.waiting.split_off(later);
        let mut bytes = core::mem::replace(&mut self.waiting, later);
        // Until all it spoke of was taken the chip says nothing new: neither a length nor by its line.
        self.said -= part;
        bytes.resize(len as usize, 0);
        match &self.mem {
            Some(mem) => mem.write(offset, &bytes),
            None => return Err(Fail { status: Status::Refused, aux: 0 }),
        }
        Ok(())
    }

    fn write_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail> {
        self.answers()?;
        assert!(at.addr >= 0x1_0000 && !at.fixed, "bulk beside the transmit window");
        let mut bytes = vec![0; len as usize];
        match &self.mem {
            Some(mem) => mem.read(offset, &mut bytes),
            None => return Err(Fail { status: Status::Refused, aux: 0 }),
        }
        self.transmit(at.addr, &bytes);
        Ok(())
    }

    fn card_irq(&mut self, on: bool) {
        self.line = on;
    }

    fn now(&self) -> u64 {
        self.ns
    }

    fn pause_us(&mut self, us: u32) {
        self.ns += u64::from(us) * 1000;
    }
}

impl ModelCard for Chip {
    fn attach(&mut self, mem: Arc<HostMem>) {
        self.mem = Some(mem);
    }

    fn advance_to(&mut self, ns: u64) {
        self.ns = self.ns.max(ns);
    }

    fn irq_line(&mut self) -> bool {
        self.line && self.reasons() & self.local32(0x1100) != 0
    }
}
