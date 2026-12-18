// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: app-host `DslApp` calendar (design artifacts: CalendarView) — the months a program
//! shows come from the clock, never from the program. On the clock's tick, a program that
//! declares `CalendarEvent::Month(Int, Str, Int, List<CalDay>)` gets the month before, today's
//! month and the month after as `Month(0|1|2, title, today, days)` (`today`: the day of the month
//! in today's month, 0 in the others) — once when the time is first known, and again when the
//! zone's date or the locale changed; a tick that changed neither dispatches nothing. The grid is
//! `crate::cal_month`, the title the clock's calendar names (`clock::month_title`). A `CalDay` is
//! `cell` (its index in the grid), `day`, `label` (the day as text), `out` (a day of the month
//! before or after) and `today`.
//! OWNERS: @runtime @ui
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the grid and its edges in `cal_month.rs` (host); the board: the shell's calendar
//!   opens on today's month with today marked

use super::*;
use crate::cal_month;
use nexus_dsl_runtime::Value;

impl super::DslApp {
    /// Whether the mounted program declares the calendar event.
    pub(super) fn calendar_supported(&self) -> bool {
        self.view.runtime.event_case("CalendarEvent", "Month").is_some()
    }

    /// Dispatches the three months around `civil`'s date when the date or the locale changed
    /// since the last dispatch. Whether the app changed.
    pub(super) fn calendar_apply(&mut self, civil: &tz_lite::Civil) -> bool {
        let Some((event, case)) = self.view.runtime.event_case("CalendarEvent", "Month") else {
            return false;
        };
        let today = (civil.year, civil.month, civil.day);
        if self.cal_shown == Some(today) && self.cal_locale == self.locale_tag {
            return false;
        }
        self.cal_shown = Some(today);
        self.cal_locale.clear();
        self.cal_locale.push_str(&self.locale_tag);
        let mut layout = false;
        let mut paint = false;
        for (index, by) in [(0i64, -1i32), (1, 0), (2, 1)] {
            let (year, month) = cal_month::shifted(civil.year, civil.month, by);
            let title = super::clock::month_title(&self.locale_tag, year, month);
            let days = cal_month::grid(year, month, today)
                .iter()
                .enumerate()
                .map(|(cell, day)| self.cal_value(cell, day))
                .collect();
            let shown_today = if by == 0 { i64::from(civil.day) } else { 0 };
            let tokens = tokens_for(self.theme_mode);
            let device = device_for(
                self.shell_profile,
                self.w,
                &self.locale_tag,
                &self.keymap,
                self.theme_mode,
            );
            let locale = super::app_locale!(self);
            let damage = self.view.dispatch(
                tokens,
                &device,
                &locale,
                &mut self.host,
                event,
                case,
                alloc::vec![
                    Value::Int(index),
                    Value::Str(title),
                    Value::Int(shown_today),
                    Value::List(days)
                ],
            );
            match damage {
                Ok(nexus_dsl_runtime::Damage::Layout) => layout = true,
                Ok(nexus_dsl_runtime::Damage::Paint) => paint = true,
                _ => {}
            }
        }
        if layout {
            self.relayout_bounded();
        }
        layout || paint
    }

    /// One cell as a `CalDay`.
    fn cal_value(&self, cell: usize, day: &cal_month::Day) -> Value {
        self.record_of([
            ("cell", Value::Int(cell as i64)),
            ("day", Value::Int(i64::from(day.day))),
            ("label", Value::Str(alloc::format!("{}", day.day))),
            ("out", Value::Bool(day.out)),
            ("today", Value::Bool(day.today)),
        ])
    }

    /// A host record as the program reads it: the fields it names, sorted by symbol (the
    /// `Value::Record` contract). A field the program never reads has no symbol and is left out.
    pub(super) fn record_of<const N: usize>(&self, named: [(&str, Value); N]) -> Value {
        let mut fields: alloc::vec::Vec<(u32, Value)> = alloc::vec::Vec::new();
        for (name, value) in named {
            if let Some(sym) = self.symbols.iter().position(|s| s == name) {
                fields.push((sym as u32, value));
            }
        }
        fields.sort_by_key(|(sym, _)| *sym);
        Value::Record(fields)
    }
}
