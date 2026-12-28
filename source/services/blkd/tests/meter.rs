// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the medium's speed as blkd counts it (TASK-0318 P1): which class a request belongs to,
//! what a class says, and how often it says it.
//! OWNERS: @runtime

use blkd::meter::{Figures, Meter, Op, Shape};

const SECTOR: usize = 512;

/// Counts until a line is due and returns it.
fn until_line(
    meter: &mut Meter,
    mut one: impl FnMut(&mut Meter, u64) -> Option<Figures>,
) -> Figures {
    (0..1_000).find_map(|i| one(meter, i)).expect("a line within a thousand requests")
}

#[test]
fn a_long_request_is_a_run_and_a_short_one_goes_on_or_jumps() {
    let mut meter = Meter::new();
    let run = until_line(&mut meter, |m, i| m.count(Op::Read, i * 128, 64 * 1024, SECTOR, 250_000));
    assert_eq!((run.op, run.shape, run.requests), (Op::Read, Shape::Run, 64));
    assert_eq!((run.bytes, run.ns), (64 * 64 * 1024, 64 * 250_000));

    let mut meter = Meter::new();
    // The first request has nothing to go on from: it is a jump, the rest go on.
    let next = until_line(&mut meter, |m, i| m.count(Op::Read, i * 8, 4096, SECTOR, 1_000));
    assert_eq!((next.shape, next.requests), (Shape::Next, 64));

    let mut meter = Meter::new();
    let jump = until_line(&mut meter, |m, i| m.count(Op::Write, i * 1_000, 4096, SECTOR, 1_000));
    assert_eq!((jump.op, jump.shape), (Op::Write, Shape::Jump));
}

#[test]
fn reads_and_writes_do_not_break_each_other_s_order() {
    let mut meter = Meter::new();
    let next = until_line(&mut meter, |m, i| {
        let write = m.count(Op::Write, 90_000 + i * 500, 512, SECTOR, 1);
        assert!(write.is_none_or(|f| (f.op, f.shape) == (Op::Write, Shape::Jump)));
        m.count(Op::Read, i * 8, 4096, SECTOR, 1_000).filter(|f| f.shape == Shape::Next)
    });
    assert_eq!(next.op, Op::Read);
}

#[test]
fn a_flush_has_no_place_and_no_bytes() {
    let mut meter = Meter::new();
    let sync = until_line(&mut meter, |m, _| m.count(Op::Sync, 0, 0, SECTOR, 2_000_000));
    assert_eq!((sync.op, sync.bytes, sync.requests), (Op::Sync, 0, 64));
}

#[test]
fn a_class_speaks_after_64_requests_and_then_after_four_times_as_many() {
    let mut meter = Meter::new();
    let spoke: Vec<u64> = (0..20_000)
        .filter_map(|i| meter.count(Op::Read, i * 1_000, 4096, SECTOR, 1_000))
        .map(|f| f.requests)
        .collect();
    assert_eq!(spoke, [64, 256, 1_024, 4_096, 16_384]);
}

#[test]
fn the_line_has_the_sum_the_shortest_and_the_longest() {
    let mut meter = Meter::new();
    let figures = until_line(&mut meter, |m, i| {
        m.count(Op::Read, i * 128, 65_536, SECTOR, if i == 5 { 900_000 } else { 240_000 })
    });
    assert_eq!(
        figures.to_string(),
        "blkd: perf (op=read shape=run n=64 kib=4096 us=16020 min_us=240 max_us=900)"
    );
}

#[test]
fn test_reject_an_overflow_at_the_disk_s_end() {
    let mut meter = Meter::new();
    // Nothing here trusts the caller's numbers: the largest ones count without a wrap or a panic.
    let figures =
        until_line(&mut meter, |m, _| m.count(Op::Read, u64::MAX, usize::MAX, 0, u64::MAX));
    assert_eq!((figures.bytes, figures.ns), (u64::MAX, u64::MAX));
}
