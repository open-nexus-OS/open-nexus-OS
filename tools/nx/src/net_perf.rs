// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The network's speed as a run log shows it (TASK-0249 P0): the harness's `SELFTEST:
//!          net perf …` lines, what the kernel's window right behind each direction's sum says the
//!          bytes cost the harts (`KINIT: hart busy pm`), and the quietest long window's wakes.
//!          One reader for `nx net perf` (a person, `scripts/board-test.sh`) and for
//!          `nx ledger series add` (the values per board cycle). The stock system's values on the
//!          same path are data (`docs/board/measurements/net-reference.toml`): a target, best
//!          effort, never a gate.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; tools/nx/tests/net_cli.rs, tools/nx/tests/ledger_series.rs

use std::fmt::Write as _;
use std::path::Path;

/// The stock system's values, one table per medium.
pub(crate) const REFERENCE: &str = "docs/board/measurements/net-reference.toml";
/// The target against the stock system.
const TARGET_PERCENT: u64 = 80;
/// The harness's last own work is behind this line; from it on it only watches.
const WATCHING: &str = "SELFTEST: input window open";
/// The kernel's windows are this long from there on (10 s, on a hart that is not late).
const IDLE_WINDOW_MS: u64 = 9_000;

/// The values of one medium, `0` = not in the log. The order is [`KEYS`]'.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Values(pub(crate) [u64; KEYS.len()]);

/// What is recorded per medium: the rate each way (kbit/s, the median run), what a megabyte cost
/// all harts together (µs of one hart), the answer time.
pub(crate) const KEYS: [&str; 6] =
    ["down_kbit", "up_kbit", "down_cpu_us_mb", "up_cpu_us_mb", "rtt_p50_us", "rtt_p99_us"];
const DOWN: usize = 0;
const UP: usize = 1;
const CPU: usize = 2;
const P50: usize = 4;
const P99: usize = 5;

/// One log's reading.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    /// `eth` or `wlan`, as the stack names the interface that carried it.
    pub(crate) medium: String,
    pub(crate) values: Values,
    /// The run with the widest windows, down and up (kbit/s).
    pub(crate) wide: [u64; 2],
    /// `FAIL` lines of the reading.
    pub(crate) failed: Vec<String>,
}

/// The `key=value` words after a line's opening parenthesis.
fn word<'t>(line: &'t str, key: &str) -> Option<&'t str> {
    let inner = &line[line.find('(')? + 1..];
    inner.split([' ', ')']).find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
}

fn number(line: &str, key: &str) -> Option<u64> {
    word(line, key)?.parse().ok()
}

fn way(line: &str) -> Option<usize> {
    match word(line, "dir")? {
        "down" => Some(DOWN),
        "up" => Some(UP),
        _ => None,
    }
}

fn median(mut v: Vec<u64>) -> u64 {
    v.sort_unstable();
    v.get(v.len() / 2).copied().unwrap_or(0)
}

/// The log's reading; `None` when the harness read no speed in this run.
pub(crate) fn read(text: &str) -> Option<Reading> {
    let mut out = Reading::default();
    let mut runs: [Vec<u64>; 2] = Default::default();
    // The sum whose window has not ended yet: its direction, its bytes, the harts.
    let mut open: Option<(usize, u64, u64)> = None;
    let mut seen = false;
    for raw in text.lines() {
        if let Some(at) = raw.find("SELFTEST: net perf ") {
            let line = raw[at..].trim_end();
            seen = true;
            if line.contains(" perf FAIL (") {
                out.failed.push(line.to_string());
            } else if line.contains(" perf run (") {
                let (Some(dir), Some(kbit)) = (way(line), number(line, "kbit_s")) else { continue };
                if number(line, "run") == Some(0) {
                    out.wide[dir] = kbit;
                } else {
                    runs[dir].push(kbit);
                }
            } else if line.contains(" perf sum (") {
                out.medium = word(line, "if").unwrap_or("").to_string();
                open = (|| Some((way(line)?, number(line, "bytes")?, number(line, "harts")?)))();
            } else if line.contains(" perf rtt (") {
                out.values.0[P50] = number(line, "p50_us").unwrap_or(0);
                out.values.0[P99] = number(line, "p99_us").unwrap_or(0);
            }
        } else if raw.contains("KINIT: hart busy pm (") {
            let Some((dir, bytes, harts)) = open.take() else { continue };
            let (Some(ms), Some(mean)) = (number(raw, "window_ms"), number(raw, "mean")) else {
                continue;
            };
            // permille of ms = µs, of one hart; the mean is over all of them.
            if let Some(cost) = (ms * mean * harts * 1_000_000).checked_div(bytes) {
                out.values.0[CPU + dir] = cost;
            }
        }
    }
    for (dir, kbit) in runs.into_iter().enumerate() {
        out.values.0[dir] = median(kbit);
    }
    seen.then_some(out)
}

/// Wakes a second, all tasks together, in the quietest window after the harness's own work; none
/// when the log ends before one closed. The first window there still holds the ladder's tail.
pub(crate) fn idle_wakes(text: &str) -> Option<u64> {
    text.lines()
        .skip_while(|l| !l.contains(WATCHING))
        .filter(|l| l.contains("KINIT: wake top ("))
        .skip(1)
        .filter_map(|l| Some((number(l, "window_ms")?, number(l, "total")?)))
        .filter(|(ms, _)| *ms >= IDLE_WINDOW_MS)
        .map(|(ms, total)| total * 1_000 / ms)
        .min()
}

/// The stock system's values for `medium`; `None` when none were taken.
pub(crate) fn reference(root: &Path, medium: &str) -> Result<Option<Values>, String> {
    let path = root.join(REFERENCE);
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{REFERENCE}: {e}"))?;
    let table: toml::Table = text.parse().map_err(|e| format!("{REFERENCE}: {e}"))?;
    let Some(toml::Value::Table(t)) = table.get(medium) else { return Ok(None) };
    let mut values = Values::default();
    for (slot, key) in values.0.iter_mut().zip(KEYS) {
        if let Some(toml::Value::Integer(n)) = t.get(key) {
            *slot = u64::try_from(*n).unwrap_or(0);
        }
    }
    Ok(Some(values))
}

/// A value scaled down with one decimal, `-` when there is none.
fn tenths(v: u64, per: u64) -> String {
    if v == 0 {
        "-".to_string()
    } else {
        format!("{}.{}", v / per, v % per * 10 / per)
    }
}

/// The reading in one line, then each value against the stock system's where that was measured.
pub(crate) fn render(r: &Reading, stock: Option<Values>, idle: Option<u64>) -> String {
    let mut out = String::new();
    let stock = stock.unwrap_or_default();
    let v = |i: usize| tenths(r.values.0[i], 1_000);
    let _ = writeln!(
        out,
        "net: perf (if={} down={} up={} Mbit/s, rtt p50={} p99={} ms, cpu down={} up={} ms/MB, idle={} wakes/s)",
        if r.medium.is_empty() { "?" } else { &r.medium },
        v(DOWN),
        v(UP),
        v(P50),
        v(P99),
        v(CPU + DOWN),
        v(CPU + UP),
        idle.map_or("-".to_string(), |n| n.to_string())
    );
    for (dir, name) in [(DOWN, "down"), (UP, "up")] {
        let (got, want) = (r.values.0[dir], stock.0[dir]);
        let _ = write!(out, "  {name:<5}  {:>6} Mbit/s", tenths(got, 1_000));
        if let Some(percent) = (got * 100).checked_div(want) {
            let _ = write!(out, "  {percent} % of the stock system's {}", tenths(want, 1_000));
            if percent < TARGET_PERCENT {
                let _ = write!(out, " (target {TARGET_PERCENT} %, best effort)");
            }
        }
        let _ = writeln!(
            out,
            "\n         cpu {} ms/MB (stock {}), widest window {} Mbit/s",
            tenths(r.values.0[CPU + dir], 1_000),
            tenths(stock.0[CPU + dir], 1_000),
            tenths(r.wide[dir], 1_000)
        );
    }
    let _ = writeln!(
        out,
        "  answer p50 {} ms, p99 {} ms (stock {} / {})",
        tenths(r.values.0[P50], 1_000),
        tenths(r.values.0[P99], 1_000),
        tenths(stock.0[P50], 1_000),
        tenths(stock.0[P99], 1_000)
    );
    out
}

/// What keeps the reading from being one: `FAIL` lines, a direction without a run or a cost.
pub(crate) fn problems(r: &Reading) -> Vec<String> {
    let mut out = r.failed.clone();
    for (dir, name) in [(DOWN, "down"), (UP, "up")] {
        if r.values.0[dir] == 0 {
            out.push(format!("no run {name}"));
        } else if r.values.0[CPU + dir] == 0 {
            out.push(format!("no kernel window behind the sum of {name}: its cost is unknown"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = include_str!("../tests/fixtures/net/perf.txt");

    #[test]
    fn a_log_s_lines_become_one_reading() {
        let r = read(LOG).expect("a reading");
        assert_eq!(r.medium, "eth");
        // Medians of three; 100 MB in a window of 3,000 ms at 50 permille of 8 harts = 1,200 ms.
        assert_eq!(r.values.0, [640_000, 500_000, 12_000, 6_000, 1_900, 18_700]);
        assert_eq!(r.wide, [800_000, 510_000]);
        assert!(problems(&r).is_empty(), "{:?}", problems(&r));
        assert_eq!(idle_wakes(LOG), Some(17), "the 3 s windows are no idle windows");
        let boot = LOG.replace(WATCHING, "SELFTEST: gone");
        assert_eq!(idle_wakes(&boot), None, "a boot's windows are no idle windows");
    }

    #[test]
    fn a_window_that_ended_before_the_sum_is_not_its_cost() {
        let early = LOG.replace("SELFTEST: net perf sum (if=eth dir=down", "SELFTEST: gone (");
        let r = read(&early).expect("a reading");
        assert_eq!(r.values.0[CPU], 0);
        assert_eq!(problems(&r), ["no kernel window behind the sum of down: its cost is unknown"]);
    }

    #[test]
    fn test_reject_a_reading_that_failed() {
        let r = read("SELFTEST: net perf FAIL (dir=down)\n").expect("a reading");
        assert_eq!(r.failed.len(), 1);
        assert_eq!(problems(&r).len(), 3);
        assert!(read("SELFTEST: net iface ok\n").is_none());
    }

    #[test]
    fn a_target_missed_is_said_not_failed() {
        let r = read(LOG).expect("a reading");
        let stock = Values([1_000_000, 500_000, 4_500, 2_700, 1_900, 18_700]);
        let out = render(&r, Some(stock), Some(17));
        assert!(
            out.contains("64 % of the stock system's 1000.0 (target 80 %, best effort)"),
            "{out}"
        );
        assert!(out.contains("100 % of the stock system's 500.0\n"), "{out}");
        assert!(
            out.starts_with(
                "net: perf (if=eth down=640.0 up=500.0 Mbit/s, rtt p50=1.9 p99=18.7 ms, cpu \
                 down=12.0 up=6.0 ms/MB, idle=17 wakes/s)\n"
            ),
            "{out}"
        );
    }
}
