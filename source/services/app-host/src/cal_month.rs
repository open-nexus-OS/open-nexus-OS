// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a month as the calendar shows it (design artifacts: CalendarView) — the days of one
//! civil month in Monday-first weeks, the last days of the month before and the first of the
//! month after filling its first and last week, today marked; as many weeks as the month spans
//! (four to six). Pure: the clock (`probe/calendar.rs`) dispatches it as `CalendarEvent::Month`
//! from the zone's civil date, so a month is never written down in an app.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (leap years, a February of four weeks, a month of six, the
//!   year's turn, today only in its own month)

extern crate alloc;

use alloc::vec::Vec;

/// One cell of the month grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Day {
    /// The day of its own month (1–31).
    pub(crate) day: u8,
    /// A day of the month before or after: the first or the last week's fill.
    pub(crate) out: bool,
    /// The zone's today (never a fill day).
    pub(crate) today: bool,
}

/// The month `by` months from `year`/`month` (1–12).
pub(crate) fn shifted(year: i32, month: u8, by: i32) -> (i32, u8) {
    let index = year * 12 + i32::from(month) - 1 + by;
    (index.div_euclid(12), (index.rem_euclid(12) + 1) as u8)
}

/// The days of `year`/`month`.
pub(crate) fn days_in(year: i32, month: u8) -> u8 {
    let (next_year, next_month) = shifted(year, month, 1);
    let first = tz_lite::days_from_civil(year, month, 1);
    (tz_lite::days_from_civil(next_year, next_month, 1) - first) as u8
}

/// The ISO weekday (0 = Monday) of a civil date: day 0, 1970-01-01, was a Thursday.
fn weekday(year: i32, month: u8, day: u8) -> u8 {
    (tz_lite::days_from_civil(year, month, day) + 3).rem_euclid(7) as u8
}

/// The cells of `year`/`month` (1–12) in whole Monday-first weeks; `today` is the zone's civil
/// date.
pub(crate) fn grid(year: i32, month: u8, today: (i32, u8, u8)) -> Vec<Day> {
    let lead = i32::from(weekday(year, month, 1));
    let len = i32::from(days_in(year, month));
    let (before_year, before_month) = shifted(year, month, -1);
    let before = i32::from(days_in(before_year, before_month));
    let cells = (lead + len + 6) / 7 * 7;
    (0..cells)
        .map(|cell| {
            // The day of this month the cell holds — out of range in the fill weeks.
            let n = cell - lead + 1;
            if n < 1 {
                Day { day: (before + n) as u8, out: true, today: false }
            } else if n > len {
                Day { day: (n - len) as u8, out: true, today: false }
            } else {
                let day = n as u8;
                Day { day, out: false, today: (year, month, day) == today }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: (i32, u8, u8) = (2026, 12, 18);

    #[test]
    fn a_month_starts_on_its_weekday_and_fills_its_weeks_from_its_neighbours() {
        // 2026-12-01 is a Tuesday: one day of November before it, three of January after the 31st.
        let days = grid(2026, 12, TODAY);
        assert_eq!(days.len(), 35, "five weeks");
        assert_eq!(days[0], Day { day: 30, out: true, today: false });
        assert_eq!(days[1], Day { day: 1, out: false, today: false });
        assert_eq!(days[31], Day { day: 31, out: false, today: false });
        assert_eq!(
            days[32..].iter().map(|d| (d.day, d.out)).collect::<Vec<_>>(),
            [(1, true), (2, true), (3, true)]
        );
    }

    #[test]
    fn today_is_marked_once_and_only_in_its_own_month() {
        let days = grid(2026, 12, TODAY);
        let marked: Vec<usize> = (0..days.len()).filter(|&i| days[i].today).collect();
        assert_eq!(marked, [18], "the 18th, in the cell after the Monday 14th's week starts");
        assert!(grid(2027, 1, TODAY).iter().all(|d| !d.today), "January has no today");
        assert!(grid(2026, 11, TODAY).iter().all(|d| !d.today), "nor November");
    }

    #[test]
    fn a_month_spans_four_to_six_weeks() {
        // 2027-02-01 is a Monday and February 2027 has 28 days: exactly four weeks, no fill.
        let feb = grid(2027, 2, TODAY);
        assert_eq!(feb.len(), 28);
        assert!(feb.iter().all(|d| !d.out));
        // 2026-03-01 is a Sunday: six fill days before it, six weeks.
        assert_eq!(grid(2026, 3, TODAY).len(), 42);
    }

    #[test]
    fn february_has_its_leap_day_every_fourth_year_but_the_centuries() {
        assert_eq!(days_in(2028, 2), 29);
        assert_eq!(days_in(2027, 2), 28);
        assert_eq!(days_in(2100, 2), 28);
        assert_eq!(days_in(2000, 2), 29);
        assert_eq!(days_in(2026, 4), 30);
        assert_eq!(days_in(2026, 12), 31);
    }

    #[test]
    fn months_shift_across_the_year() {
        assert_eq!(shifted(2026, 12, 1), (2027, 1));
        assert_eq!(shifted(2026, 1, -1), (2025, 12));
        assert_eq!(shifted(2026, 6, 0), (2026, 6));
        assert_eq!(shifted(2026, 3, -14), (2025, 1));
    }

    #[test]
    fn a_january_takes_its_fill_from_december() {
        // 2027-01-01 is a Friday: Monday 28th to Thursday 31st of December before it.
        let days = grid(2027, 1, TODAY);
        assert_eq!(
            days[..4].iter().map(|d| (d.day, d.out)).collect::<Vec<_>>(),
            [(28, true), (29, true), (30, true), (31, true)]
        );
        assert_eq!(days[4], Day { day: 1, out: false, today: false });
    }
}
