// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The radio of the model chip: it answers what a routine waits for or reads back, no more. What
//! is behind an address nobody wrote yet is a number made of the address and a seed, so a routine
//! that mixes a register up is found. The same rules are in `oracle/registers.c`: the
//! reference driver sees the same chip.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// The store: what the factory wrote, made up.
const STORE: usize = 2048;
const TRIMS: usize = 0x580;

/// See the module.
#[derive(Clone, Debug)]
pub struct Radio {
    seed: u64,
    store: Vec<u8>,
    /// The analogue part's registers by path and number, once touched.
    analogue: BTreeMap<u32, u32>,
    mask: u32,
    asked: u32,
    crystal: BTreeMap<u32, u8>,
    crystal_asked: u32,
}

impl Radio {
    /// A radio with a front end of this number.
    pub fn new(seed: u64, front_end: u8) -> Self {
        let mut radio = Self {
            seed,
            store: vec![0xFF; STORE],
            analogue: BTreeMap::new(),
            mask: 0xF_FFFF,
            asked: 0,
            crystal: BTreeMap::new(),
            crystal_asked: 0,
        };
        let mut at = 4;
        for block in 0x42..0x60_u32 {
            radio.store[at] = 0x30 | (block >> 4) as u8;
            radio.store[at + 1] = (block << 4) as u8;
            at += 2;
            for place in block * 8..block * 8 + 8 {
                let made_up = radio.unknown(0x42000 + place) as u8;
                radio.store[at] = if place == 0x2CA { front_end } else { made_up };
                at += 1;
            }
        }
        for i in 0..128 {
            radio.store[TRIMS + i as usize] = radio.unknown(0x43000 + i) as u8;
        }
        radio
    }

    /// Whether its clock holds a frequency; until told, the seed says.
    pub fn holds(&mut self, holds: bool) {
        const CLOCK: u32 = 0xC5;
        let word = self.analogue(0, CLOCK) & !(1 << 15) | u32::from(holds) << 15;
        self.analogue.insert(CLOCK, word);
    }

    /// What is behind an address nobody wrote yet.
    pub fn unknown(&self, address: u32) -> u32 {
        const STEP: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut x = u64::from(address).wrapping_add(STEP.wrapping_mul(self.seed.wrapping_add(1)));
        x = (x ^ x >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ x >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        let value = (x ^ x >> 31) as u32;
        // A port that was never used.
        value & if address == 0xC400 { !(1 << 2) } else { u32::MAX }
    }

    fn analogue(&self, path: u32, reg: u32) -> u32 {
        let key = (path & 1) << 8 | reg & 0xFF;
        let unknown = || self.unknown(0x4_0000 + key) & 0xF_FFFF;
        self.analogue.get(&key).copied().unwrap_or_else(unknown)
    }

    fn crystal(&self, reg: u32) -> u8 {
        let reg = reg & 0xFF;
        self.crystal.get(&reg).copied().unwrap_or_else(|| self.unknown(0x4_1000 + reg) as u8)
    }

    /// Takes note of a register's new value.
    pub fn wrote(&mut self, reg: u32, value: u32) {
        match reg {
            0x1_0374 => self.mask = value & 0xF_FFFF,
            0x1_0370 => {
                let (path, which) = (value >> 28 & 7, value >> 20 & 0xFF);
                let mask = if value >> 31 != 0 { self.mask } else { 0xF_FFFF };
                let word = self.analogue(path, which) & !mask | value & mask;
                self.analogue.insert((path & 1) << 8 | which, word);
            }
            0x1_0378 => self.asked = value & 0x7FF,
            0x270 => {
                self.crystal_asked = value;
                if value >> 24 & 3 == 0 {
                    let (which, mask) = (value & 0xFF, (value >> 16) as u8);
                    let byte = self.crystal(which) & !mask | (value >> 8) as u8 & mask;
                    self.crystal.insert(which, byte);
                }
            }
            _ => {}
        }
    }

    /// What a register reads that does not keep what was written to it; `None` = it does.
    pub fn answers(&self, reg: u32, stored: u32) -> Option<u32> {
        Some(match reg {
            0x270 => {
                let asked = self.crystal_asked;
                let write = asked >> 24 & 3 == 0;
                let byte = if write { (asked >> 8) as u8 } else { self.crystal(asked) };
                asked & !0x8000_FF00 | u32::from(byte) << 8
            }
            0x30 => {
                let byte = self.store.get((stored >> 16 & 0x7FF) as usize).copied();
                stored & 0xFFFF_0000 | 1 << 29 | u32::from(byte.unwrap_or(0xFF))
            }
            // The other radio's registers, the firmware's mailbox.
            0xDAF0 => stored | 1 << 29,
            0x8150 => stored & !0x7F | 4,
            0x8160 => stored & !0xFF,
            0x8164 => stored & !0xFF | 1,
            // A register of the analogue part, never busy.
            0x1_174C => {
                let which = self.asked & 0xFF;
                let mut word = self.analogue(self.asked >> 8, which);
                match which {
                    0x1C => word |= 1 << 3,
                    0xB7 => word &= !(1 << 8),
                    0 if word >> 16 == 2 => word |= 1 << 16,
                    _ => {}
                }
                1 << 26 | word
            }
            // Parts of the calibration that say when they are done.
            0x1_C040 | 0x1_C064 | 0x1_C140 | 0x1_C164 => stored | 1 << 31,
            0x1_C05C | 0x1_C080 | 0x1_C15C | 0x1_C180 => stored | 1 << 2,
            0x1_C0D0 => stored | 1 << 3,
            0x1_C0FC | 0x1_C1FC => stored | 1,
            0x1_BFF8 => stored & !0xFF | 0x55,
            0x1_80FC => stored & !0xFFFF | 0x8000,
            0x1_8080 => stored & !0xFF | 4,
            _ => return None,
        })
    }
}
