// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the power chip RTC codec against goldens (synthetic dates, never a board reading)
//! and its refusals.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use pmic_rtc::{
    decode, encode, read_stable, running, stable, stopped, ReadFail, Reject, CTRL_REG, TIME_REG,
    WINDOWS,
};

/// 2026-12-16 18:30:45 UTC (synthetic).
const GOLDEN_S: u64 = 1_797_445_845;
const GOLDEN_REGS: [u8; 6] = [45, 30, 18, 15, 11, 26];

#[test]
fn the_golden_round_trips() {
    assert_eq!(encode(GOLDEN_S), Ok(GOLDEN_REGS));
    assert_eq!(decode(GOLDEN_REGS), Ok(GOLDEN_S));
}

#[test]
fn the_range_ends_round_trip() {
    // 2000-01-01 00:00:00 and 2063-12-31 23:59:59.
    assert_eq!(decode([0; 6]), Ok(946_684_800));
    assert_eq!(encode(946_684_800), Ok([0; 6]));
    let last = [59, 59, 23, 30, 11, 63];
    assert_eq!(decode(last).and_then(encode), Ok(last));
    // A leap day.
    let leap_day = [0, 0, 12, 28, 1, 24];
    assert_eq!(decode(leap_day).and_then(encode), Ok(leap_day));
}

#[test]
fn test_reject_rtc_reset_value() {
    // After a power loss the chip reads all zero: 2000-01-01 exactly (timed's own suite,
    // `tests/wall.rs`, checks that this stays below the clock's floor — a userspace crate may
    // not depend on the service).
    assert_eq!(decode([0; 6]), Ok(946_684_800));
}

#[test]
fn test_reject_rtc_out_of_range_date() {
    assert_eq!(decode([60, 0, 0, 0, 0, 26]), Err(Reject::Second));
    assert_eq!(decode([0, 60, 0, 0, 0, 26]), Err(Reject::Minute));
    assert_eq!(decode([0, 0, 24, 0, 0, 26]), Err(Reject::Hour));
    assert_eq!(decode([0, 0, 0, 0, 12, 26]), Err(Reject::Month));
    assert_eq!(decode([0, 0, 0, 0, 0, 64]), Err(Reject::Year));
    assert_eq!(decode([0, 0, 0, 28, 1, 25]), Err(Reject::Day), "2025-02-29");
    assert_eq!(decode([0, 0, 0, 30, 3, 26]), Err(Reject::Day), "April 31");
    assert_eq!(decode([0xff; 6]), Err(Reject::Second));
    assert_eq!(encode(946_684_799), Err(Reject::Year), "1999-12-31 23:59:59");
    assert_eq!(encode(2_966_371_200), Err(Reject::Year), "2064-01-01");
}

#[test]
fn the_latch_rule_and_the_control_bit() {
    assert!(stable(&GOLDEN_REGS, &GOLDEN_REGS));
    let mut next = GOLDEN_REGS;
    next[0] += 1;
    assert!(!stable(&GOLDEN_REGS, &next));
    assert_eq!(stopped(0x0f), 0x0b, "only bit 2 moves");
    assert_eq!(running(0x0b), 0x0f);
    assert_eq!(running(0x00), 0x04);
}

#[test]
fn the_windows_are_the_time_registers_and_the_control_byte() {
    assert_eq!(WINDOWS, &[(TIME_REG, 6), (CTRL_REG, 1)]);
}

#[test]
fn a_reading_counts_once_two_reads_agree() {
    let mut reads = [[1u8, 0, 0, 0, 0, 26], [2, 0, 0, 0, 0, 26], [2, 0, 0, 0, 0, 26]].into_iter();
    let got = read_stable(|| reads.next().ok_or("bus"));
    assert_eq!(got, Ok([2, 0, 0, 0, 0, 26]));
}

#[test]
fn test_reject_rtc_read_never_stable_or_refused() {
    let mut second = 0u8;
    let never = read_stable(|| -> Result<[u8; 6], ()> {
        second = (second + 1) % 60;
        Ok([second, 0, 0, 0, 0, 26])
    });
    assert_eq!(never, Err(ReadFail::Unstable));
    assert_eq!(read_stable(|| Err::<[u8; 6], _>("nak")), Err(ReadFail::Bus("nak")));
}
