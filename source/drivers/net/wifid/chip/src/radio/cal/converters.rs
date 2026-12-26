// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2022  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust, reads that only a person looks at are left out)
//
// Derived from drivers/net/wireless/realtek/rtw89/rtw8852b_rfk.c at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! The converters between the baseband and the analogue part, once after the start; and the offset
//! the receiver sees without a signal, on every channel.

use super::super::access::{Path, A, B, PATHS, RF_ALL};
use super::super::regs::*;
use super::{of, side};
use crate::bus::{Bus, Io};
use crate::regs::PHYREG_SET;
use crate::Error;

const CONVERTER_WITHIN_US: u32 = 10_000;

/// Measures the filters' resistors and writes the result down.
pub(super) fn resistors<H: Bus>(io: &mut Io<H>, path: Path) -> Result<(), Error> {
    const DONE: u32 = 1 << 3;
    const LOOKS: u32 = 15;
    let kept = io.rf_get(path, RR_RSV1, RF_ALL)?;
    io.rf_put(path, RR_RSV1, RR_RSV1_RST, 0)?;
    io.rf_put(path, RR_MOD, RR_MOD_MASK, RR_MOD_V_RX)?;
    io.rf_all(path, RR_RCKC, 0x240)?;
    for _ in 0..LOOKS {
        if io.rf_get(path, RR_RCKS, DONE)? != 0 {
            break;
        }
    }
    let found = io.rf_get(path, RR_RCKC, RR_RCKC_CA)?;
    io.rf_all(path, RR_RCKC, found)?;
    io.rf_all(path, RR_RSV1, kept)
}

/// Measures the converters of both paths.
pub(super) fn converters<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    const RUNS: u32 = 0x3_37E1;
    let kept = [io.rf_get(A, RR_MOD, RF_ALL)?, io.rf_get(B, RR_MOD, RF_ALL)?];
    io.wr32(PHYREG_SET, 0xF)?;
    io.steps("afe_init")?;
    digital_resistors(io)?;
    for path in PATHS {
        io.rf_put(path, RR_RSV1, RR_RSV1_RST, 0)?;
    }
    for path in PATHS {
        io.rf_all(path, RR_MOD, RUNS)?;
    }
    for path in PATHS {
        inwards(io, path)?;
    }
    let mut found = [[0; 2]; 2];
    for (path, found) in found.iter_mut().enumerate() {
        let at = unit_of(path);
        io.bb_put(R_ADDCK0 + at, B_ADDCK0, 0)?;
        let word = io.bb(R_ADDCKR0 + at)?;
        *found = [B_ADDCKR0_A0, B_ADDCKR0_A1].map(|mask| super::super::access::field(mask, word));
    }
    for (path, [first, second]) in found.into_iter().enumerate() {
        let at = unit_of(path);
        io.bb_all(&[
            (R_ADDCK0D + at, B_ADDCK0D_VAL, first),
            (R_ADDCK0 + at, B_ADDCK0_VAL, second >> 6),
            (R_ADDCK0D + at, B_ADDCK0D_VAL2, second & 0x3F),
            (R_ADDCK0 + at, B_ADDCK0_MAN, 3),
        ])?;
    }
    for path in PATHS {
        io.rf_all(path, RR_MODOPT, 0)?;
    }
    outwards(io, &FIRST)?;
    outwards(io, &SECOND)?;
    for path in PATHS {
        io.rf_all(path, RR_MOD, kept[path])?;
    }
    for path in PATHS {
        io.rf_put(path, RR_RSV1, RR_RSV1_RST, 1)?;
    }
    Ok(())
}

const fn unit_of(path: Path) -> u32 {
    super::unit(path)
}

fn digital_resistors<H: Bus>(io: &mut Io<H>) -> Result<(), Error> {
    io.bb_put(R_DRCK_V1, B_DRCK_V1_KICK, 1)?;
    io.bb_reached(R_DRCK_RS, B_DRCK_RS_DONE, 1, CONVERTER_WITHIN_US)?;
    io.bb_put(R_DRCK_V1, B_DRCK_V1_KICK, 0)?;
    io.bb_put(R_DRCK_FH, B_DRCK_LAT, 1)?;
    io.delay_us(1)?;
    io.bb_put(R_DRCK_FH, B_DRCK_LAT, 0)?;
    let found = io.bb_get(R_DRCK_RS, B_DRCK_RS_LPS)?;
    io.bb_put(R_DRCK_V1, B_DRCK_V1_SEL, 0)?;
    io.bb_put(R_DRCK_V1, B_DRCK_V1_CV, found)
}

/// The converter a path hears with.
fn inwards<H: Bus>(io: &mut Io<H>, path: Path) -> Result<(), Error> {
    /// Whether a path's converter is on its own.
    const ALONE: u32 = 1 << 1;
    let at = unit_of(path);
    let (delay, look) = (
        [R_PATH0_SAMPL_DLY_T_V1, R_PATH1_SAMPL_DLY_T_V1][path],
        of(path, "check_addc_a", "check_addc_b"),
    );
    if path == A {
        io.bb_put(R_ADDCK0, B_ADDCK0_MAN, 0)?;
        io.bb_put(R_PATH1_SAMPL_DLY_T_V1, 0x30, 0)?;
    }
    let by_hand = R_P0_NRBW + side(path);
    io.bb_all(&[
        (by_hand, B_P0_NRBW_DBG, 1),
        (R_ANAPAR, B_ANAPAR_ADCCLK, 0),
        (R_ANAPAR, B_ANAPAR_FLTRST, 0),
        (R_ANAPAR, B_ANAPAR_FLTRST, 1),
        (R_ANAPAR_PW15, B_ANAPAR_PW15_H, 0xF),
        (R_ANAPAR, B_ANAPAR_EN, 0),
        (delay, ALONE, 1),
        (R_ANAPAR_PW15, B_ANAPAR_PW15_H, 0x3),
    ])?;
    io.steps(look)?;
    io.bb_put(R_ADDCK0 + at, B_ADDCK0_TRG, 1)?;
    io.bb_put(R_ADDCK0 + at, B_ADDCK0_TRG, 0)?;
    io.delay_us(1)?;
    io.bb_put(R_ADDCK0 + at, B_ADDCK0, 1)?;
    io.bb_reached(R_ADDCKR0 + at, 1, 1, CONVERTER_WITHIN_US)?;
    io.steps(look)?;
    io.bb_all(&[
        (delay, ALONE, 0),
        (R_ANAPAR, B_ANAPAR_EN, 1),
        (R_ANAPAR_PW15, B_ANAPAR_PW15_H, 0xC),
        (R_ANAPAR, B_ANAPAR_ADCCLK, 1),
        (by_hand, B_P0_NRBW_DBG, 0),
    ])
}

/// The converter a path sends with: its steps, what says that a part of them is done, and what is
/// looked at when it is over.
struct Outwards {
    steps: [&'static str; 3],
    done: [[(u32, u32); 2]; 2],
    look: &'static [&'static str],
    results: [(u32, u32); 2],
    by_hand: u32,
}

const FIRST: Outwards = Outwards {
    steps: ["dack_s0_1", "dack_s0_2", "dack_s0_3"],
    done: [
        [(R_DACK_S0P0, B_DACK_S0P0_OK), (R_DACK_S0P1, B_DACK_S0P1_OK)],
        [(R_DACK_S0P2, B_DACK_S0P2_OK), (R_DACK_S0P3, B_DACK_S0P3_OK)],
    ],
    look: &[],
    results: [(R_DCOF0, B_DCOF0_V), (R_DCOF8, B_DCOF8_V)],
    by_hand: R_P0_NRBW,
};
const SECOND: Outwards = Outwards {
    steps: ["dack_s1_1", "dack_s1_2", "dack_s1_3"],
    done: [
        [(R_DACK_S1P0, B_DACK_S1P0_OK), (R_DACK_S1P1, B_DACK_S1P1_OK)],
        [(R_DACK10S, B_DACK_S1P2_OK), (R_DACK11S, B_DACK_S1P3_OK)],
    ],
    look: &["check_dadc_en_b", "check_addc_b", "check_dadc_dis_b"],
    results: [(R_DACK10, B_DACK10), (R_DACK11, B_DACK11)],
    by_hand: R_P1_DBGMOD,
};

fn outwards<H: Bus>(io: &mut Io<H>, path: &Outwards) -> Result<(), Error> {
    /// The last of its results: what its register shows from then on.
    const LAST: u32 = 15;
    for (steps, done) in path.steps.iter().zip(&path.done) {
        io.steps(steps)?;
        for (reg, mask) in done {
            io.bb_reached(*reg, *mask, 1, CONVERTER_WITHIN_US)?;
        }
    }
    io.steps(path.steps[2])?;
    path.look.iter().try_for_each(|steps| io.steps(steps))?;
    io.bb_put(path.by_hand, B_P0_NRBW_DBG, 1)?;
    for (reg, mask) in path.results {
        io.bb_put(reg, mask, LAST)?;
    }
    io.bb_put(path.by_hand, B_P0_NRBW_DBG, 0)
}

/// Measures the receiver's offset on both paths. `follows` = the sender's power follows its
/// temperature, and must not while this runs.
pub(super) fn offset<H: Bus>(io: &mut Io<H>, follows: bool) -> Result<(), Error> {
    for path in PATHS {
        let kept = io.rf_get(path, RR_RSV1, RF_ALL)?;
        let fine = io.rf_get(path, RR_DCK, RR_DCK_FINE)?;
        if follows {
            io.bb_put(R_P0_TSSI_TRK + side(path), B_P0_TSSI_TRK_EN, 1)?;
        }
        io.rf_put(path, RR_RSV1, RR_RSV1_RST, 0)?;
        io.rf_put(path, RR_DCK, RR_DCK_FINE, 0)?;
        io.rf_put(path, RR_MOD, RR_MOD_MASK, RR_MOD_V_RX)?;
        measure_offset(io, path)?;
        io.rf_put(path, RR_DCK, RR_DCK_FINE, fine)?;
        io.rf_all(path, RR_RSV1, kept)?;
        if follows {
            io.bb_put(R_P0_TSSI_TRK + side(path), B_P0_TSSI_TRK_EN, 0)?;
        }
    }
    Ok(())
}

pub(super) fn measure_offset<H: Bus>(io: &mut Io<H>, path: Path) -> Result<(), Error> {
    io.rf_put(path, RR_DCK1, RR_DCK1_CLR, 0)?;
    io.rf_put(path, RR_DCK, RR_DCK_LV, 0)?;
    io.rf_put(path, RR_DCK, RR_DCK_LV, 1)?;
    io.delay_us(1_000)
}
