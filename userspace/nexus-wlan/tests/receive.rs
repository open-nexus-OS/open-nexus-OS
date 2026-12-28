// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the order of received frames: whatever the air does, every item comes back exactly
//! once, what is delivered is in order, and no packet number is delivered twice.

use nexus_wlan::receive::{Arrival, Drop, Fate, Receive, WINDOW};
use proptest::prelude::*;

const MILLISECOND: u64 = 1_000_000;

fn frame(sequence: u16, packet: u64) -> Arrival {
    Arrival {
        flow: 0,
        sequence,
        fragment: 0,
        more: false,
        retry: false,
        group: false,
        packet: Some((packet, 0)),
    }
}

/// Feeds and collects.
struct Side {
    receive: Receive<u32>,
    got: Vec<(u32, Fate)>,
}

impl Side {
    fn new() -> Side {
        Side { receive: Receive::new(), got: Vec::new() }
    }

    fn accept(&mut self, arrival: Arrival, item: u32, now: u64) {
        let got = &mut self.got;
        self.receive.accept(arrival, item, now, &mut |item, fate| got.push((item, fate)));
    }

    fn open(&mut self, start: u16, size: u16) {
        let got = &mut self.got;
        self.receive.open(0, start, size, &mut |item, fate| got.push((item, fate)));
    }

    fn tick(&mut self, now: u64) {
        let got = &mut self.got;
        self.receive.tick(now, &mut |item, fate| got.push((item, fate)));
    }

    fn take(&mut self) -> Vec<(u32, Fate)> {
        core::mem::take(&mut self.got)
    }

    fn delivered(&mut self) -> Vec<u32> {
        self.take()
            .iter()
            .filter(|(_, fate)| *fate == Fate::Deliver)
            .map(|(item, _)| *item)
            .collect()
    }
}

#[test]
fn a_repeated_frame_is_delivered_once() {
    let mut side = Side::new();
    side.accept(frame(5, 1), 1, 0);
    side.accept(Arrival { retry: true, ..frame(5, 1) }, 2, 0);
    // The same number without the repeat bit is another frame.
    side.accept(frame(5, 2), 3, 0);
    assert_eq!(
        side.take(),
        [(1, Fate::Deliver), (2, Fate::Drop(Drop::Duplicate)), (3, Fate::Deliver)]
    );
}

#[test]
fn the_parts_of_one_packet_are_not_repeats_of_each_other() {
    let mut side = Side::new();
    side.accept(Arrival { more: true, ..frame(5, 1) }, 1, 0);
    side.accept(Arrival { fragment: 1, retry: true, ..frame(5, 2) }, 2, 0);
    side.accept(Arrival { fragment: 1, retry: true, ..frame(5, 2) }, 3, 0);
    assert_eq!(
        side.take(),
        [(1, Fate::Deliver), (2, Fate::Deliver), (3, Fate::Drop(Drop::Duplicate))]
    );
}

#[test]
fn test_reject_replayed_data_frame() {
    let mut side = Side::new();
    side.accept(frame(1, 10), 1, 0);
    side.accept(frame(2, 10), 2, 0);
    side.accept(frame(3, 9), 3, 0);
    side.accept(frame(4, 11), 4, 0);
    let replayed = Fate::Drop(Drop::Replayed);
    assert_eq!(side.take(), [(1, Fate::Deliver), (2, replayed), (3, replayed), (4, Fate::Deliver)]);
}

#[test]
fn test_reject_frame_for_one_under_the_key_of_all() {
    let mut side = Side::new();
    side.accept(Arrival { packet: Some((7, 1)), ..frame(1, 0) }, 1, 0);
    side.accept(Arrival { group: true, packet: Some((7, 0)), ..frame(2, 0) }, 2, 0);
    side.accept(Arrival { group: true, packet: Some((7, 1)), ..frame(3, 0) }, 3, 0);
    let wrong = Fate::Drop(Drop::WrongKey);
    assert_eq!(side.take(), [(1, wrong), (2, wrong), (3, Fate::Deliver)]);
}

#[test]
fn an_aggregate_is_put_in_order() {
    let mut side = Side::new();
    side.open(4094, WINDOW);
    for (sequence, packet, item) in [(4095, 2, 2), (0, 3, 3), (4094, 1, 1), (1, 4, 4)] {
        side.accept(frame(sequence, packet), item, 0);
    }
    assert_eq!(side.delivered(), [1, 2, 3, 4]);
    assert_eq!(side.receive.next_deadline(), None);
}

#[test]
fn a_missing_frame_is_waited_for_and_given_up() {
    let mut side = Side::new();
    side.open(10, WINDOW);
    side.accept(frame(11, 2), 2, 0);
    side.accept(frame(13, 4), 4, 10 * MILLISECOND);
    let deadline = side.receive.next_deadline().unwrap();
    assert_eq!(deadline, 50 * MILLISECOND);
    side.tick(deadline - 1);
    assert!(side.got.is_empty());
    side.tick(deadline);
    assert_eq!(side.delivered(), [2]);
    // The next gap has a wait of its own, and a frame from the first one comes too late.
    side.accept(frame(10, 1), 1, deadline);
    assert_eq!(side.take(), [(1, Fate::Drop(Drop::Late))]);
    side.tick(side.receive.next_deadline().unwrap());
    assert_eq!(side.delivered(), [4]);
    assert_eq!(side.receive.missing(), 2, "10 and 12; that 10 came late does not take it back");
}

#[test]
fn the_sender_may_move_its_window_or_say_what_it_gave_up() {
    let mut side = Side::new();
    side.open(0, 8);
    side.accept(frame(1, 1), 1, 0);
    side.accept(frame(2, 2), 2, 0);
    // Eight ahead: number 0 is given up, and what waited behind it is handed out at once.
    side.accept(frame(8, 3), 8, 0);
    assert_eq!(side.delivered(), [1, 2]);
    let got = &mut side.got;
    side.receive.advance(0, 8, 0, &mut |item, fate| got.push((item, fate)));
    assert_eq!(side.delivered(), [8]);
    // An old number is no step back.
    let got = &mut side.got;
    side.receive.advance(0, 3, 0, &mut |item, fate| got.push((item, fate)));
    side.accept(frame(9, 4), 9, 0);
    assert_eq!(side.delivered(), [9]);
    assert_eq!(side.receive.missing(), 6, "number 0, and 3 to 7");
}

#[test]
fn a_new_key_starts_its_own_numbers_and_leaving_drops_what_waits() {
    let mut side = Side::new();
    side.open(0, WINDOW);
    side.accept(frame(1, 900), 1, 0);
    let got = &mut side.got;
    side.receive.installed(0, 0, &mut |item, fate| got.push((item, fate)));
    assert_eq!(side.delivered(), [1]);
    side.open(100, WINDOW);
    side.accept(frame(100, 1), 2, 0);
    side.accept(frame(102, 3), 3, 0);
    let got = &mut side.got;
    side.receive.reset(&mut |item, fate| got.push((item, fate)));
    assert_eq!(side.take(), [(2, Fate::Deliver), (3, Fate::Drop(Drop::Reset))]);
    assert_eq!(side.receive.next_deadline(), None);
}

proptest! {
    /// A sender with a window, an air that loses, repeats and reorders within it.
    #[test]
    fn every_item_comes_back_once_and_in_order(
        start in 0u16..4096,
        size in 1u16..=WINDOW,
        plan in prop::collection::vec((0u16..100, 0u16..12, any::<bool>()), 1..300),
    ) {
        let mut side = Side::new();
        side.open(start, size);
        let mut now = 0;
        let mut given = 0u32;
        // Each planned frame: is it lost, how far is it held up, does it come twice.
        let mut arrivals: Vec<(u64, u16)> = Vec::new();
        for (number, (loss, late, twice)) in plan.iter().enumerate() {
            if *loss < 10 {
                continue;
            }
            let at = number as u64 + u64::from((*late).min(size.saturating_sub(1) / 2));
            arrivals.push((at, number as u16));
            if *twice {
                arrivals.push((at + 1, number as u16));
            }
        }
        arrivals.sort();
        for (_, number) in &arrivals {
            now += MILLISECOND;
            side.tick(now);
            let sequence = start.wrapping_add(*number) & 0xfff;
            side.accept(frame(sequence, u64::from(*number) + 1), u32::from(*number), now);
            given += 1;
        }
        while let Some(deadline) = side.receive.next_deadline() {
            prop_assert!(deadline > now || side.got.len() < given as usize);
            now = deadline.max(now);
            side.tick(now);
        }
        prop_assert_eq!(side.got.len(), given as usize);
        let delivered = side.delivered();
        prop_assert!(delivered.is_sorted_by(|a, b| a < b), "out of order: {:?}", delivered);
    }

    /// Any numbers at all: nothing is lost inside, nothing panics.
    #[test]
    fn any_numbers_keep_the_count(
        steps in prop::collection::vec((0u8..20, any::<u16>(), any::<u8>(), any::<[bool; 4]>(), 0u64..20), 0..200),
    ) {
        let mut side = Side::new();
        let mut now = 0;
        let mut given = 0;
        for (flow, number, kind, [retry, more, group, sealed], wait) in steps {
            now += wait * MILLISECOND;
            let got = &mut side.got;
            let mut out = |item, fate| got.push((item, fate));
            match kind {
                0..=9 => side.receive.open(flow, number, number, &mut out),
                10..=14 => side.receive.close(flow, &mut out),
                15..=24 => side.receive.advance(flow, number, now, &mut out),
                25..=34 => side.receive.tick(now, &mut out),
                35..=39 => side.receive.installed(kind - 35, u64::from(number), &mut out),
                _ => {
                    let arrival = Arrival {
                        flow,
                        sequence: number & 0xfff,
                        fragment: kind & 1,
                        more,
                        retry,
                        group,
                        packet: sealed.then_some((u64::from(number), kind & 3)),
                    };
                    side.receive.accept(arrival, given, now, &mut out);
                    given += 1;
                }
            }
        }
        let got = &mut side.got;
        side.receive.reset(&mut |item, fate| got.push((item, fate)));
        let mut items: Vec<u32> = side.got.iter().map(|(item, _)| *item).collect();
        items.sort();
        prop_assert_eq!(items, (0..given).collect::<Vec<_>>());
    }
}
