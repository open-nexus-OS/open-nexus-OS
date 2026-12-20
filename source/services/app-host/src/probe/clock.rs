// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! app-host `DslApp` clock subsystem (RFC-0076): the HOST drives the minute
//! tick — it queries `timed`'s UTC walltime over the `svc.time` route,
//! converts via `tz-lite` using the windowd-pushed region data, and
//! dispatches a `ClockEvent::Tick(time, date)` into apps that declare it.
//! Apps without the event are untouched (no wakeups, no state).

use super::*;

/// Calendar display names per shipped language (TASK-0305). This is HOST-side
/// display data on purpose: weekday and month names are the same 19 strings
/// for every app, so putting them in each app's i18n catalog would duplicate
/// them N times and let them drift. They move into the locale packs when
/// RFC-0077 grows a shared platform catalog.
///
/// ISO weekday order (0 = Monday). Every glyph these can emit is pinned into
/// the baked atlas by `CALENDAR_WIDE` in `nexus-text-baked`'s build script —
/// an unlisted CJK codepoint would render as `?`.
struct Calendar {
    weekdays: [&'static str; 7],
    months: [&'static str; 12],
    /// How the pieces assemble. The order really is language-specific:
    /// German puts the day first ("26. Juli"), English the month.
    format: DateFormat,
    /// What follows the year in a month's title where the year comes first (`年`, `년 `).
    year_mark: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DateFormat {
    /// `Sunday, July 26`
    WeekdayMonthDay,
    /// `Sonntag, 26. Juli`
    WeekdayDayMonth,
    /// `7月26日 日曜日`
    MonthDayWeekday,
}

const EN: Calendar = Calendar {
    weekdays: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
    months: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    format: DateFormat::WeekdayMonthDay,
    year_mark: "",
};

const DE: Calendar = Calendar {
    weekdays: ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"],
    months: [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ],
    format: DateFormat::WeekdayDayMonth,
    year_mark: "",
};

const JA: Calendar = Calendar {
    weekdays: ["月曜日", "火曜日", "水曜日", "木曜日", "金曜日", "土曜日", "日曜日"],
    months: ["1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月"],
    format: DateFormat::MonthDayWeekday,
    year_mark: "年",
};

const KO: Calendar = Calendar {
    weekdays: ["월요일", "화요일", "수요일", "목요일", "금요일", "토요일", "일요일"],
    months: ["1월", "2월", "3월", "4월", "5월", "6월", "7월", "8월", "9월", "10월", "11월", "12월"],
    format: DateFormat::MonthDayWeekday,
    year_mark: "년 ",
};

const ZH: Calendar = Calendar {
    weekdays: ["星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日"],
    months: ["1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月"],
    format: DateFormat::MonthDayWeekday,
    year_mark: "年",
};

/// The calendar for a BCP-47-ish tag, matched on the language subtag only
/// ("de-DE" and "de-AT" share one calendar). Unknown tags fall back to
/// English — a wrong-language date beats no date.
fn calendar_for(locale: &str) -> &'static Calendar {
    let lang = locale.split(['-', '_']).next().unwrap_or("");
    match lang {
        "de" => &DE,
        "ja" => &JA,
        "ko" => &KO,
        "zh" => &ZH,
        _ => &EN,
    }
}

impl super::DslApp {
    /// Whether the mounted program declares the clock event or the calendar's months, which
    /// the clock's tick dispatches (`probe/calendar.rs`).
    pub(super) fn clock_supported(&self) -> bool {
        self.view.runtime.event_case("ClockEvent", "Tick").is_some() || self.calendar_supported()
    }

    /// Region push from windowd (`OP_SURFACE_REGION`): update tz/hour-format
    /// and re-tick immediately; a locale change swaps the active pack catalog
    /// and re-emits the scene (RFC-0077); a keymap change re-emits the
    /// `device.keymap` axis + dispatches `KeymapEvent::Changed` (RFC-0075
    /// Phase 8b). Returns whether a re-render is needed.
    pub(super) fn apply_region(
        &mut self,
        hour_fmt: u8,
        locale: &str,
        tz: &str,
        keymap: &str,
    ) -> bool {
        self.clock_hour24 = hour_fmt == nexus_display_proto::surface_text::REGION_HOUR_24;
        if tz_lite::zone(tz).is_some() {
            self.clock_tz.clear();
            self.clock_tz.push_str(tz);
            self.host.screencap.set_zone(tz); // the screenshot's file name (TASK-0068)
        }
        let locale_changed = self.apply_locale(locale);
        let keymap_changed = self.apply_keymap(keymap);
        let ticked = self.clock_tick();
        locale_changed || keymap_changed || ticked
    }

    /// Applies a pushed keymap tag: updates the `device.keymap` env axis
    /// (reemit re-selects `if device.keymap` arms — the size-class pattern)
    /// and dispatches `KeymapEvent::Changed(tag)` into programs that declare
    /// it (the ime-ui reloads its data-driven rows). Returns scene-changed.
    fn apply_keymap(&mut self, keymap: &str) -> bool {
        use nexus_dsl_runtime::Value;
        if keymap.is_empty() || keymap == self.keymap {
            return false;
        }
        self.keymap.clear();
        self.keymap.push_str(keymap);
        let tokens = tokens_for(self.theme_mode);
        let device =
            device_for(self.shell_profile, self.w, &self.locale_tag, &self.keymap, self.theme_mode);
        let mut changed = false;
        let reemit_ok = {
            let locale_src = super::app_locale!(self);
            self.view.reemit(tokens, &device, &locale_src).is_ok()
        };
        if reemit_ok {
            self.relayout_retained();
            self.interaction_reset();
            self.anim_sync();
            changed = true;
        }
        if let Some((event, case)) = self.view.runtime.event_case("KeymapEvent", "Changed") {
            let damage = {
                let locale_src = super::app_locale!(self);
                self.view.dispatch(
                    tokens,
                    &device,
                    &locale_src,
                    &mut self.host,
                    event,
                    case,
                    alloc::vec![Value::Str(alloc::string::String::from(keymap))],
                )
            };
            match damage {
                Ok(nexus_dsl_runtime::Damage::Layout) => {
                    self.relayout_retained();
                    changed = true;
                }
                Ok(nexus_dsl_runtime::Damage::Paint) => changed = true,
                _ => {}
            }
        }
        changed
    }

    /// Selects the pack catalog for a pushed locale tag — exact tag first,
    /// then primary language subtag (`de-DE` → `de`); no match = baked
    /// default. On an actual swap: `reemit` + relayout + bounded proof marker
    /// (tag only, never content). Returns whether the scene changed.
    fn apply_locale(&mut self, locale: &str) -> bool {
        if locale.is_empty() || locale == self.locale_tag {
            return false;
        }
        self.locale_tag.clear();
        self.locale_tag.push_str(locale);
        let lang = locale.split('-').next().unwrap_or(locale);
        let idx = self
            .catalogs
            .iter()
            .position(|(tag, _)| tag == locale)
            .or_else(|| self.catalogs.iter().position(|(tag, _)| tag == lang));
        if idx == self.active_catalog {
            return false;
        }
        self.active_catalog = idx;
        let tokens = tokens_for(self.theme_mode);
        let device =
            device_for(self.shell_profile, self.w, &self.locale_tag, &self.keymap, self.theme_mode);
        let locale_src = super::app_locale!(self);
        if self.view.reemit(tokens, &device, &locale_src).is_err() {
            raw_marker("apphost: FAIL locale reemit");
            return false;
        }
        self.relayout_retained();
        self.interaction_reset();
        self.anim_sync();
        // Bounded end-to-end proof (RFC-0077): ≤8 per boot, tag only.
        static LOCALE_MARKS: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
        let marks = LOCALE_MARKS.load(core::sync::atomic::Ordering::Relaxed);
        if marks < 8 {
            LOCALE_MARKS.store(marks + 1, core::sync::atomic::Ordering::Relaxed);
            raw_marker(&alloc::format!("apphost: locale {locale} applied"));
        }
        true
    }

    /// When the app's clock timer must fire (absolute monotonic ns): the next minute
    /// boundary, or "now" before the first tick. `None` = the app declares no clock event —
    /// nothing to arm (TASK-0324 P7-d: the clock is a one-shot timer, not a recv timeout).
    /// While a tick is owed (`CLOCK_OWED`) nothing is armed: the reply that empties the call
    /// table runs it (`probe/calls.rs`).
    pub(super) fn clock_deadline_ns(&self) -> Option<u64> {
        let armed = self.clock_supported() && self.clock_deadline_ns != CLOCK_OWED;
        armed.then_some(self.clock_deadline_ns.max(1))
    }

    /// Queries walltime, converts, dispatches `ClockEvent::Tick(time, date)` and, when the
    /// date or the locale changed, the calendar's months (`calendar_apply`).
    /// Returns whether the app changed (re-render). Bounded: one IPC + const
    /// math per minute.
    pub(super) fn clock_tick(&mut self) -> bool {
        use nexus_dsl_runtime::Value;
        if !self.clock_supported() {
            return false;
        }
        #[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
        let Ok(wall) = crate::time_client::walltime_now() else {
            // Effect calls are in flight on the shared inbox: the wall clock is not asked now.
            // The tick is OWED — its timer disarmed, the reply that empties the call table
            // runs it (`probe/calls.rs`), never a retry on a timer.
            self.clock_deadline_ns = CLOCK_OWED;
            self.host.replay.calls.borrow_mut().owe(crate::svc_calls::Owe::Tick);
            return false;
        };
        #[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
        let wall: Option<u64> = None;
        let Some(epoch_ns) = wall else {
            self.clock_deadline_ns = mono_now_ns().saturating_add(60_000_000_000);
            return false; // placeholder stays — never fake time
        };
        let Some(zone) = tz_lite::zone(&self.clock_tz) else {
            self.clock_deadline_ns = mono_now_ns().saturating_add(60_000_000_000);
            return false;
        };
        let civil = tz_lite::to_civil(epoch_ns, zone);
        let mut hm = [0u8; 8];
        let n = tz_lite::format_hm(&civil, self.clock_hour24, &mut hm);
        let time = alloc::string::String::from(core::str::from_utf8(&hm[..n]).unwrap_or("--:--"));
        let date = date_text(&self.locale_tag, &civil);
        // The next tick: just past the minute boundary (the timer's absolute deadline).
        let sec_in_min = (epoch_ns / 1_000_000_000) % 60;
        self.clock_deadline_ns =
            mono_now_ns().saturating_add(((60 - sec_in_min) * 1000 + 200) * 1_000_000);
        let calendar = self.calendar_apply(&civil);
        let Some((event, case)) = self.view.runtime.event_case("ClockEvent", "Tick") else {
            return calendar;
        };
        let tokens = tokens_for(self.theme_mode);
        let device =
            device_for(self.shell_profile, self.w, &self.locale_tag, &self.keymap, self.theme_mode);
        let locale = super::app_locale!(self);
        let damage = self.view.dispatch(
            tokens,
            &device,
            &locale,
            &mut self.host,
            event,
            case,
            alloc::vec![Value::Str(time), Value::Str(date)],
        );
        // A tick changes a few rows (the clock's): the layout diff names them, not the whole
        // surface — a full raster each minute cost the board most of a second.
        let changed = match damage {
            Ok(nexus_dsl_runtime::Damage::Layout) => {
                self.relayout_bounded();
                true
            }
            Ok(nexus_dsl_runtime::Damage::Paint) => true,
            _ => false,
        };
        if changed {
            // One-shot end-to-end proof (RFC-0076): the first tick that
            // changed the app's clock state. Count-only.
            static TICK_MARKED: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(false);
            if !TICK_MARKED.swap(true, core::sync::atomic::Ordering::Relaxed) {
                raw_marker("apphost: clock tick applied");
            }
        }
        changed || calendar
    }
}

/// A month as the calendar's header writes it in `locale`'s calendar: "Dezember 2026",
/// "December 2026", "2026年12月", "2026년 12월".
pub(super) fn month_title(locale: &str, year: i32, month: u8) -> alloc::string::String {
    let cal = calendar_for(locale);
    let name = cal.months[usize::from(month.saturating_sub(1).min(11))];
    match cal.format {
        DateFormat::MonthDayWeekday => alloc::format!("{year}{}{name}", cal.year_mark),
        DateFormat::WeekdayMonthDay | DateFormat::WeekdayDayMonth => {
            alloc::format!("{name} {year}")
        }
    }
}

/// A civil day as the clock writes it in `locale`'s calendar (weekday, day, month).
pub(super) fn date_text(locale: &str, civil: &tz_lite::Civil) -> alloc::string::String {
    let cal = calendar_for(locale);
    let weekday = cal.weekdays[usize::from(civil.weekday.min(6))];
    let month = cal.months[usize::from(civil.month.saturating_sub(1).min(11))];
    match cal.format {
        DateFormat::WeekdayMonthDay => alloc::format!("{weekday}, {month} {}", civil.day),
        DateFormat::WeekdayDayMonth => alloc::format!("{weekday}, {}. {month}", civil.day),
        DateFormat::MonthDayWeekday => alloc::format!("{month}{}日 {weekday}", civil.day),
    }
}

/// The clock's deadline while its tick is owed: no timer (`clock_deadline_ns`), and a fired
/// one-shot never finds it due.
const CLOCK_OWED: u64 = u64::MAX;

/// The monotonic clock the timer deadlines are expressed in (0 off-target).
pub(super) fn mono_now_ns() -> u64 {
    #[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
    {
        nexus_abi::nsec().unwrap_or(0)
    }
    #[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
    {
        0
    }
}
