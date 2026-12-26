// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, the tables as files, every read inside
// them)
//
// Derived from drivers/net/wireless/realtek/rtw89/{phy.c,phy.h,rtw8852b_table.c,
// rtw8852b_rfk_table.c} at commit ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its
// BSD-3-Clause option (ADR-0116).

//! The tables beside this crate (`tables/README.md`): register values the chip's maker measured,
//! read where they lie. A table for the radio has rows for several boards: it begins with the
//! boards it knows, and its rows stand behind conditions that name one of them.

use super::access::{Path, RF_ALL};
use crate::bus::{Bus, Io};
use crate::Error;

static BASEBAND: &[u8] = include_bytes!("../../tables/baseband.bin");
static GAIN: &[u8] = include_bytes!("../../tables/gain.bin");
static RADIO: [&[u8]; 2] =
    [include_bytes!("../../tables/radio_a.bin"), include_bytes!("../../tables/radio_b.bin")];
static CALIBRATION: &[u8] = include_bytes!("../../tables/calibration.bin");
static STEPS: &[u8] = include_bytes!("../../tables/steps.bin");

/// Little-endian words of a table; `None` beyond its end.
fn word(table: &[u8], index: usize) -> Option<u32> {
    let at = index.checked_mul(4)?;
    table.get(at..)?.first_chunk::<4>().map(|raw| u32::from_le_bytes(*raw))
}

/// The rows of a table: an address or a condition, and a value.
#[derive(Clone, Copy)]
pub(crate) struct Rows<'a>(&'a [u8]);

/// Which rows of a table hold: the board's front end and the chip's cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Board {
    pub front_end: u8,
    pub cut: u8,
}

/// The kinds of a condition, in the highest four bits of a row's address.
mod condition {
    pub const CHECK: u32 = 0x4;
    pub const IF: u32 = 0x8;
    pub const ELSE_IF: u32 = 0x9;
    pub const ELSE: u32 = 0xA;
    pub const END: u32 = 0xB;
    pub const BOARD: u32 = 0xF;
    /// Any front end, any cut.
    pub const ANY: u32 = 0xFF;
}

impl<'a> Rows<'a> {
    pub(crate) fn baseband() -> Self {
        Self(BASEBAND)
    }

    pub(crate) fn gain() -> Self {
        Self(GAIN)
    }

    pub(crate) fn radio(path: Path) -> Self {
        Self(RADIO[path])
    }

    pub(crate) fn calibration() -> Self {
        Self(CALIBRATION)
    }

    /// Rows out of other bytes.
    #[cfg(test)]
    pub(crate) fn of(table: &'a [u8]) -> Self {
        Self(table)
    }

    fn row(self, index: usize) -> Option<(u32, u32)> {
        Some((word(self.0, 2 * index)?, word(self.0, 2 * index + 1)?))
    }

    /// The board whose rows hold for this one, and the number of rows that name boards. An exact
    /// one goes before one for every cut, before the newest cut of this front end, before the
    /// newest cut of any.
    fn board(self, board: Board) -> Option<(u32, usize)> {
        let named =
            |i: usize| self.row(i).map(|(what, _)| what).filter(|w| w >> 28 == condition::BOARD);
        let boards = (0..).take_while(|i| named(*i).is_some()).count();
        if boards == 0 {
            return Some((self.row(0)?.0 & 0x0FFF_FFFF, 0));
        }
        let all = || (0..boards).filter_map(named).map(|what| what & 0x0FFF_FFFF);
        let front_end = |what: u32| what >> 16 & 0xFF;
        let exact = |cut: u32| {
            let wanted = u32::from(board.front_end) << 16 | cut;
            all().find(|what| *what == wanted)
        };
        let newest = |wanted: u32| {
            all().filter(|what| front_end(*what) == wanted).max_by_key(|what| what & 0xFF)
        };
        let what = exact(board.cut.into())
            .or_else(|| exact(condition::ANY))
            .or_else(|| newest(board.front_end.into()))
            .or_else(|| newest(condition::ANY))?;
        Some((what, boards))
    }

    /// Hands every row that holds for `board` to `take`, in order. An error: the table does not
    /// know the board, or a condition no board of it meets.
    pub(crate) fn each(
        self,
        board: Board,
        mut take: impl FnMut(u32, u32) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (wanted, first) = self.board(board).ok_or(Error::Table)?;
        let (mut target, mut holds, mut found) = (0, true, false);
        let mut index = first;
        while let Some((what, value)) = self.row(index) {
            index += 1;
            match what >> 28 {
                condition::IF | condition::ELSE_IF => target = what & 0x0FFF_FFFF,
                condition::ELSE if !found => return Err(Error::Table),
                condition::ELSE => holds = false,
                condition::END => (holds, found) = (true, false),
                condition::CHECK => {
                    holds = !found && target == wanted;
                    found |= holds;
                }
                _ if holds => take(what, value)?,
                _ => {}
            }
        }
        Ok(())
    }
}

/// A row of a table that is a wait: how long, in microseconds.
const fn pause(reg: u32) -> Option<u32> {
    Some(match reg {
        0xFE => 50_000,
        0xFD => 5_000,
        0xFC => 1_000,
        0xFB => 50,
        0xFA => 5,
        0xF9 => 1,
        _ => return None,
    })
}

/// The value of a row that is to be left out.
const LEAVE: u32 = 0xBABE_CAFE;

impl<B: Bus> Io<B> {
    /// Writes a table of the baseband.
    pub(crate) fn load_baseband(&mut self, rows: Rows<'_>, board: Board) -> Result<(), Error> {
        rows.each(board, |reg, value| match pause(reg) {
            Some(us) => self.delay_us(us),
            None if value == LEAVE => Ok(()),
            None => self.bb_put(reg, u32::MAX, value),
        })
    }

    /// Writes a path's table. The rows of the registers near the baseband go to `also`: the
    /// firmware restores them when it wakes the radio.
    pub(crate) fn load_radio(
        &mut self,
        path: Path,
        board: Board,
        mut also: impl FnMut(u32),
    ) -> Result<(), Error> {
        Rows::radio(path).each(board, |reg, value| {
            if reg == 0xFE {
                return self.delay_us(50_000);
            }
            self.rf_put(path, reg, RF_ALL, value)?;
            if reg >= 0x100 {
                also(reg << 20 | value);
            }
            Ok(())
        })
    }

    /// Runs a list of the calibration's steps by its name.
    pub(crate) fn steps(&mut self, name: &str) -> Result<(), Error> {
        self.run_steps(STEPS, name)
    }

    fn run_steps(&mut self, table: &[u8], name: &str) -> Result<(), Error> {
        let steps = list(table, name).ok_or(Error::Table)?;
        for step in steps.as_chunks::<STEP>().0 {
            let part = |i: usize| word(step, i).ok_or(Error::Table);
            let (kind, reg, mask, value) = (part(0)?, part(1)?, part(2)?, part(3)?);
            match kind & 0xFF {
                0 => self.rf_put((kind >> 8 & 1) as Path, reg, mask, value)?,
                1 => self.bb_put(reg, mask, value)?,
                2 => self.bb_set(reg, mask)?,
                3 => self.bb_clr(reg, mask)?,
                4 => self.delay_us(value)?,
                _ => return Err(Error::Table),
            }
        }
        Ok(())
    }
}

/// Bytes of a step.
const STEP: usize = 16;

/// The steps of a list. `None` = no such list, or it does not lie inside the table.
fn list<'a>(table: &'a [u8], name: &str) -> Option<&'a [u8]> {
    const HEAD: usize = 8;
    const ENTRY: usize = 32;
    let lists = (word(table, 0)? as usize).checked_mul(ENTRY)?;
    let (entries, steps) = table.get(HEAD..)?.split_at_checked(lists)?;
    let entry = entries.as_chunks::<ENTRY>().0.iter().find(|entry| {
        let end = entry[..24].iter().position(|byte| *byte == 0).unwrap_or(24);
        &entry[..end] == name.as_bytes()
    })?;
    let first = (word(entry, 6)? as usize).checked_mul(STEP)?;
    let len = (word(entry, 7)? as usize).checked_mul(STEP)?;
    steps.get(first..first.checked_add(len)?).filter(|steps| !steps.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn table(rows: &[(u32, u32)]) -> Vec<u8> {
        rows.iter().flat_map(|(a, v)| [a.to_le_bytes(), v.to_le_bytes()]).flatten().collect()
    }

    fn holds(rows: &[(u32, u32)], front_end: u8, cut: u8) -> Result<Vec<u32>, Error> {
        let mut got = Vec::new();
        let raw = table(rows);
        Rows::of(&raw).each(Board { front_end, cut }, |reg, _| {
            got.push(reg);
            Ok(())
        })?;
        Ok(got)
    }

    const TWO_BOARDS: [(u32, u32); 10] = [
        (0xF001_0001, 0),
        (0xF002_00FF, 0),
        (0x100, 1),
        (0x8001_0001, 0),
        (0x4000_0000, 0),
        (0x101, 1),
        (0x9002_00FF, 0),
        (0x4000_0000, 0),
        (0x102, 1),
        (0xB000_0000, 0),
    ];

    #[test]
    fn a_table_gives_each_board_its_own_rows() {
        assert_eq!(holds(&TWO_BOARDS, 1, 1), Ok([0x100, 0x101].into()));
        // Another cut of a front end the table knows for every cut, and one it knows for one.
        assert_eq!(holds(&TWO_BOARDS, 2, 5), Ok([0x100, 0x102].into()));
        assert_eq!(holds(&TWO_BOARDS, 1, 3), Ok([0x100, 0x101].into()));
    }

    #[test]
    fn test_reject_a_board_the_table_does_not_know() {
        assert_eq!(holds(&TWO_BOARDS, 3, 1), Err(Error::Table));
    }

    #[test]
    fn test_reject_table_section_beyond_its_file() {
        // A list of two steps whose table ends behind the first one, and one that begins nowhere.
        let mut raw = Vec::new();
        for value in [1u32, 2] {
            raw.extend_from_slice(&value.to_le_bytes());
        }
        raw.extend_from_slice(b"two\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        for value in [0u32, 2, 1, 0x4000, 0xF, 1] {
            raw.extend_from_slice(&value.to_le_bytes());
        }
        assert_eq!(list(&raw, "two"), None);
        raw.extend_from_slice(&[0; 16]);
        assert!(list(&raw, "two").is_some());
        assert_eq!(list(&raw, "three"), None);
        raw[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(list(&raw, "two"), None);
        assert_eq!(list(&raw[..20], "two"), None);
        // Half a row ends a table.
        assert_eq!(Rows::of(&table(&TWO_BOARDS)[..76]).row(9), None);
    }

    #[test]
    fn every_list_of_the_published_steps_lies_inside() {
        let lists = word(STEPS, 0).unwrap() as usize;
        assert_eq!(lists, 54);
        for entry in STEPS[8..8 + 32 * lists].as_chunks::<32>().0 {
            let end = entry.iter().position(|byte| *byte == 0).unwrap();
            assert!(list(STEPS, core::str::from_utf8(&entry[..end]).unwrap()).is_some());
        }
    }
}
