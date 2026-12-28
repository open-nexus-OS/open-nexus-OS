// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The boot medium's speed as a run log shows it (TASK-0318 P1): the block service's
//!          `blkd: perf (` lines — what the disk took for each kind of request the system sent it —
//!          and the harness's `SELFTEST: disk perf file (` lines, one file through the user's file
//!          system. Set beside each other they name the bound of a file: the share of its time that
//!          passed at the disk, and what the same disk gives in long runs. One reader for `nx disk
//!          perf` (a person, `scripts/board-test.sh`) and for `nx ledger series add`. The stock
//!          system's values on the same medium are data (`docs/board/measurements/
//!          disk-reference.toml`): a target, best effort, never a gate.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; tools/nx/tests/disk_cli.rs

use std::fmt::Write as _;
use std::path::Path;

/// The stock system's values on the same medium.
pub(crate) const REFERENCE: &str = "docs/board/measurements/disk-reference.toml";
/// The target against the stock system, and the share from which on a part is the bound.
const TARGET_PERCENT: u64 = 80;

/// What a cycle records, `0` = not in the log. The order is [`KEYS`]'.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Values(pub(crate) [u64; KEYS.len()]);

/// Rates in KiB/s: the disk in long runs, the disk in short requests one after the other, one file
/// through the file system. Times in µs: one short request somewhere else, one flush.
pub(crate) const KEYS: [&str; 9] = [
    "run_read_kib_s",
    "next_read_kib_s",
    "jump_read_us",
    "next_write_kib_s",
    "jump_write_us",
    "sync_us",
    "file_read_kib_s",
    "file_write_kib_s",
    "run_write_kib_s",
];
const RUN_READ: usize = 0;
const NEXT_READ: usize = 1;
const JUMP_READ: usize = 2;
const NEXT_WRITE: usize = 3;
const JUMP_WRITE: usize = 4;
const SYNC: usize = 5;
const FILE_READ: usize = 6;
const FILE_WRITE: usize = 7;
const RUN_WRITE: usize = 8;

/// One log's reading.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub(crate) values: Values,
    /// The mean length of the short requests one after the other, read and write (KiB).
    short_kib: [u64; 2],
    /// The backend blkd runs (`sdhci`, `virtio-blk`), with the card's mode where it has one.
    disk: String,
    failed: Vec<String>,
}

/// The `key=value` words after a line's opening parenthesis.
fn word<'t>(line: &'t str, key: &str) -> Option<&'t str> {
    let inner = &line[line.find('(')? + 1..];
    inner.split([' ', ')']).find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
}

fn number(line: &str, key: &str) -> Option<u64> {
    word(line, key)?.parse().ok()
}

fn rate(kib: u64, us: u64) -> u64 {
    (u128::from(kib) * 1_000_000).checked_div(u128::from(us)).unwrap_or(0) as u64
}

/// The log's reading; `None` when no disk spoke. Every class counts from the service's start, so
/// its last line is the whole.
pub(crate) fn read(text: &str) -> Option<Reading> {
    let mut out = Reading::default();
    let mut seen = false;
    for line in text.lines() {
        if let Some(at) = line.find("blkd: perf (") {
            seen |= class(&mut out, &line[at..]).is_some();
        } else if let Some(at) = line.find("SELFTEST: disk perf ") {
            let line = line[at..].trim_end();
            seen = true;
            if line.contains(" perf FAIL (") {
                out.failed.push(line.to_string());
                continue;
            }
            let slot = match word(line, "dir") {
                Some("read") => FILE_READ,
                Some("write") => FILE_WRITE,
                _ => continue,
            };
            out.values.0[slot] = number(line, "kib_s").unwrap_or(0);
        } else if let Some(at) = line.find("blkd: backend ok (") {
            let line = &line[at..];
            out.disk = word(line, "kind").unwrap_or("").to_string();
            if let (Some(mode), Some(bus)) = (word(line, "mode"), word(line, "bus")) {
                let _ = write!(out.disk, " {mode} x{bus}");
            }
        }
    }
    seen.then_some(out)
}

/// One class's line into the reading.
fn class(out: &mut Reading, line: &str) -> Option<()> {
    let (n, kib, us) = (number(line, "n")?, number(line, "kib")?, number(line, "us")?);
    let each = us.checked_div(n)?;
    let (slot, value) = match (word(line, "op")?, word(line, "shape")?) {
        ("read", "run") => (RUN_READ, rate(kib, us)),
        ("write", "run") => (RUN_WRITE, rate(kib, us)),
        ("read", "next") => {
            out.short_kib[0] = kib / n;
            (NEXT_READ, rate(kib, us))
        }
        ("write", "next") => {
            out.short_kib[1] = kib / n;
            (NEXT_WRITE, rate(kib, us))
        }
        ("read", "jump") => (JUMP_READ, each),
        ("write", "jump") => (JUMP_WRITE, each),
        ("sync", _) => (SYNC, each),
        _ => return None,
    };
    out.values.0[slot] = value;
    Some(())
}

/// The stock system's values; `None` when none were taken.
pub(crate) fn reference(root: &Path) -> Result<Option<Values>, String> {
    let path = root.join(REFERENCE);
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{REFERENCE}: {e}"))?;
    let table: toml::Table = text.parse().map_err(|e| format!("{REFERENCE}: {e}"))?;
    let mut values = Values::default();
    for (slot, key) in values.0.iter_mut().zip(KEYS) {
        if let Some(toml::Value::Integer(n)) = table.get(key) {
            *slot = u64::try_from(*n).unwrap_or(0);
        }
    }
    Ok(Some(values))
}

/// KiB/s as MB/s (10^6 bytes) with one decimal, `-` when there is none.
fn mb(kib_s: u64) -> String {
    if kib_s == 0 {
        return "-".to_string();
    }
    let tenths = kib_s * 1024 / 100_000;
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// The reading in one line, each value against the stock system's where that was measured, and the
/// bound of a file.
pub(crate) fn render(r: &Reading, stock: Option<Values>) -> String {
    let v = r.values.0;
    let us = |v: u64| if v == 0 { "-".to_string() } else { v.to_string() };
    let mut out = String::new();
    let _ = writeln!(
        out,
        "disk: perf ({} read={} write={} MB/s, file read={} write={} MB/s, request read={} write={} flush={} us)",
        if r.disk.is_empty() { "?" } else { &r.disk },
        mb(v[RUN_READ].max(v[NEXT_READ])),
        mb(v[RUN_WRITE].max(v[NEXT_WRITE])),
        mb(v[FILE_READ]),
        mb(v[FILE_WRITE]),
        us(v[JUMP_READ]),
        us(v[JUMP_WRITE]),
        us(v[SYNC]),
    );
    if let Some(stock) = stock {
        for (at, name) in [(RUN_READ, "read"), (RUN_WRITE, "write")] {
            if let Some(percent) = (v[at] * 100).checked_div(stock.0[at]).filter(|p| *p > 0) {
                let _ = write!(
                    out,
                    "  {name} in runs {percent} % of the stock system's {}",
                    mb(stock.0[at])
                );
                let missed = percent < TARGET_PERCENT;
                out.push_str(if missed { " (target 80 %, best effort)\n" } else { "\n" });
            }
        }
    }
    let ways = [
        ("read", FILE_READ, NEXT_READ, RUN_READ, 0),
        ("write", FILE_WRITE, NEXT_WRITE, RUN_WRITE, 1),
    ];
    for (name, file, next, run, short) in ways {
        // The time a KiB of the file took and the part of it at the disk: rates turned over.
        let Some(share) = (v[file] * 100).checked_div(v[next]).filter(|s| *s > 0) else { continue };
        let _ = write!(
            out,
            "  a file's {name}: {} % of its time at the disk, in requests of {} KiB; ",
            share.min(100),
            r.short_kib[short]
        );
        let bound = if share < TARGET_PERCENT {
            "the bound is the services above the disk".to_string()
        } else if v[run] > 0 && v[next] * 100 / v[run] < TARGET_PERCENT {
            format!(
                "the bound is the requests' length (the disk gives {} MB/s in runs)",
                mb(v[run])
            )
        } else {
            "the bound is the disk and its driver".to_string()
        };
        let _ = writeln!(out, "{bound}");
    }
    out
}

/// What keeps the reading from being one: a `FAIL` line, a file way without its rate or without the
/// disk's own beside it.
pub(crate) fn problems(r: &Reading) -> Vec<String> {
    let mut out = r.failed.clone();
    for (name, file, next) in [("read", FILE_READ, NEXT_READ), ("write", FILE_WRITE, NEXT_WRITE)] {
        if r.values.0[file] == 0 {
            out.push(format!("no file {name}"));
        } else if r.values.0[next] == 0 {
            out.push(format!("no `blkd: perf (op={name} shape=next` line: the disk's part of the file is unknown"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = include_str!("../tests/fixtures/disk/perf.txt");

    #[test]
    fn the_last_line_of_a_class_is_its_reading() {
        let r = read(LOG).expect("a reading");
        let v = r.values.0;
        assert_eq!(v[RUN_READ], 256_000, "16 MiB in 64 ms");
        assert_eq!((v[NEXT_READ], v[NEXT_WRITE]), (25_000, 20_000));
        assert_eq!((v[JUMP_READ], v[JUMP_WRITE], v[SYNC]), (200, 300, 1_000));
        assert_eq!((v[FILE_READ], v[FILE_WRITE]), (20_480, 10_240));
        assert_eq!(r.short_kib, [4, 4]);
        assert!(problems(&r).is_empty());
        assert_eq!(read("blkd: ready\n"), None);
    }

    #[test]
    fn a_file_s_bound_is_named_from_the_rates() {
        let r = read(LOG).expect("a reading");
        let text = render(&r, None);
        assert!(
            text.contains("a file's read: 81 % of its time at the disk, in requests of 4 KiB; the bound is the requests' length (the disk gives 262.1 MB/s in runs)"),
            "{text}"
        );
        assert!(
            text.contains("a file's write: 51 % of its time at the disk, in requests of 4 KiB; the bound is the services above the disk"),
            "{text}"
        );
        // Without a faster shape of the same disk, the disk itself is the bound.
        let mut slow = r.clone();
        slow.values.0[RUN_READ] = 26_000;
        assert!(render(&slow, None).contains("a file's read: 81 % of its time at the disk, in requests of 4 KiB; the bound is the disk and its driver"));
    }

    #[test]
    fn the_stock_system_s_rate_is_a_target() {
        let r = read(LOG).expect("a reading");
        let mut stock = Values::default();
        stock.0[RUN_READ] = 400_000;
        let text = render(&r, Some(stock));
        assert!(
            text.contains("read in runs 64 % of the stock system's 409.6 (target 80 %"),
            "{text}"
        );
        stock.0[RUN_READ] = 300_000;
        assert!(!render(&r, Some(stock)).contains("best effort"), "85 % is there");
    }

    #[test]
    fn test_reject_a_half_reading_and_a_failed_bench() {
        let half: String =
            LOG.lines().filter(|l| !l.contains("dir=read")).map(|l| format!("{l}\n")).collect();
        assert_eq!(problems(&read(&half).expect("a reading")), ["no file read"]);
        let blind: String = LOG
            .lines()
            .filter(|l| !l.contains("op=write shape=next"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(problems(&read(&blind).expect("a reading")).len(), 1);
        let failed = format!("{LOG}SELFTEST: disk perf FAIL (step=compare)\n");
        assert_eq!(
            problems(&read(&failed).expect("a reading")),
            ["SELFTEST: disk perf FAIL (step=compare)"]
        );
        // A cut or foreign line changes nothing.
        let noise =
            format!("{LOG}blkd: perf (op=read shape=run n=0 kib=1 us=1)\nblkd: perf (op=re\n");
        assert_eq!(read(&noise), read(LOG));
    }
}
