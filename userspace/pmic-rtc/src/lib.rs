// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The board power chip's RTC function (TASK-0299 P2, RFC-0131), measured on the stock
//! system 2026-12-16 (build/agents/result-legwork-pmic-rtc-2026-12-16.md): six BINARY time
//! registers from `0x0d` — second, minute, hour, day−1, month−1, year−2000 — and a control
//! register `0x1d` whose bit 2 runs the counter. The counter is not writable while it runs:
//! clear the bit (read-modify-write, the other bits are not ours), write the six bytes in one
//! burst, set the bit again. The latch is unreliable: read the six bytes until two consecutive
//! reads agree on the second ([`stable`], at most [`READ_TRIES`]). After a power loss the chip
//! reads all zero = 2000-01-01, which timed's floor refuses as time (`timesync: rtc unset`).
//! The register map is the function's windows in i2cd ([`WINDOWS`]); the codec is time-syncd's.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/codec.rs (round trip goldens, `test_reject_rtc_reset_value`,
//!   `test_reject_rtc_out_of_range_date`)

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// The tree's compatibles of the RTC function child (under the power chip's node): i2cd's
/// function table and time-syncd's source choice read this one list.
pub const COMPATIBLES: &[&str] = &["spacemit,p1-rtc"];
/// The first time register (seconds).
pub const TIME_REG: u8 = 0x0d;
/// Second, minute, hour, day−1, month−1, year−2000.
pub const TIME_LEN: usize = 6;
/// The control register; only [`RTC_EN`] is ours.
pub const CTRL_REG: u8 = 0x1d;
/// The counter runs while set.
pub const RTC_EN: u8 = 1 << 2;
/// Reads until two consecutive ones agree on the second.
pub const READ_TRIES: u32 = 20;
/// The register windows of the function, `(first, count)`: the only bytes a holder of the RTC
/// class may read or write on this chip.
pub const WINDOWS: &[(u8, u8)] = &[(TIME_REG, TIME_LEN as u8), (CTRL_REG, 1)];
/// The year range the chip counts (`year − 2000` in six bits).
pub const YEAR_MIN: i32 = 2000;
pub const YEAR_MAX: i32 = 2063;

/// A field the chip cannot hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    Second,
    Minute,
    Hour,
    Day,
    Month,
    Year,
}

const fn leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Unix seconds of the six time registers; every field is checked against the calendar.
pub fn decode(regs: [u8; TIME_LEN]) -> Result<u64, Reject> {
    let [sec, min, hour, day0, month0, year0] = regs;
    if sec > 59 {
        return Err(Reject::Second);
    }
    if min > 59 {
        return Err(Reject::Minute);
    }
    if hour > 23 {
        return Err(Reject::Hour);
    }
    if year0 > (YEAR_MAX - YEAR_MIN) as u8 {
        return Err(Reject::Year);
    }
    if month0 > 11 {
        return Err(Reject::Month);
    }
    let (year, month) = (YEAR_MIN + i32::from(year0), month0 + 1);
    if day0 >= days_in_month(year, month) {
        return Err(Reject::Day);
    }
    let days = tz_lite::days_from_civil(year, month, day0 + 1);
    // 2000-01-01 onward: never negative.
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec);
    u64::try_from(secs).map_err(|_| Reject::Year)
}

/// The six time registers for Unix seconds `unix_s`, or `Reject::Year` outside the chip's range.
pub fn encode(unix_s: u64) -> Result<[u8; TIME_LEN], Reject> {
    let days = i64::try_from(unix_s / 86_400).map_err(|_| Reject::Year)?;
    let rem = unix_s % 86_400;
    let (year, month, day) = tz_lite::civil_from_days(days);
    if !(YEAR_MIN..=YEAR_MAX).contains(&year) {
        return Err(Reject::Year);
    }
    Ok([
        (rem % 60) as u8,
        (rem / 60 % 60) as u8,
        (rem / 3600) as u8,
        day - 1,
        month - 1,
        (year - YEAR_MIN) as u8,
    ])
}

/// Two consecutive reads agree on the second: the latch held, `b` is the reading.
pub fn stable(a: &[u8; TIME_LEN], b: &[u8; TIME_LEN]) -> bool {
    a[0] == b[0]
}

/// The control byte with the counter stopped (the other bits as read).
pub const fn stopped(ctrl: u8) -> u8 {
    ctrl & !RTC_EN
}

/// The control byte with the counter running (the other bits as read).
pub const fn running(ctrl: u8) -> u8 {
    ctrl | RTC_EN
}

/// Why no stable reading came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFail<E> {
    /// The bus refused a read (NAK, IO, DENY, …).
    Bus(E),
    /// [`READ_TRIES`] pairs of reads never agreed on the second.
    Unstable,
}

/// Reads the six time registers through `read` until two consecutive reads agree on the
/// second (the latch rule); the later of the two is the reading.
pub fn read_stable<E>(
    mut read: impl FnMut() -> Result<[u8; TIME_LEN], E>,
) -> Result<[u8; TIME_LEN], ReadFail<E>> {
    let mut last = read().map_err(ReadFail::Bus)?;
    for _ in 0..READ_TRIES {
        let next = read().map_err(ReadFail::Bus)?;
        if stable(&last, &next) {
            return Ok(next);
        }
        last = next;
    }
    Err(ReadFail::Unstable)
}
