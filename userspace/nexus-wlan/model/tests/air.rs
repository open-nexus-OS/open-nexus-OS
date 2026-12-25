// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an air that loses, repeats and holds up frames: the station still gets there, tells
//! nothing twice and breaks no rule.

mod common;

use common::{clean, config, join, joined, protected, station, works, PASSPHRASE};
use nexus_wlan::record::Failure;
use nexus_wlan::station::{Event, Outcome};
use nexus_wlan_model::access_point::AccessPoint;
use nexus_wlan_model::air::{Weather, World};
use proptest::prelude::*;

fn weather() -> impl Strategy<Value = Weather> {
    (0u16..120, 0u16..300, 0u16..400, 1u16..12).prop_map(|(lost, twice, late, delay)| Weather {
        lost,
        twice,
        late,
        delay,
    })
}

/// Scans and joins until it stands, at most `tries` times. Returns what came of the last.
fn insist(world: &mut World, passphrase: &str, tries: usize) -> Option<Outcome> {
    let mut last = None;
    for _ in 0..tries {
        world.say(Event::Scan);
        world.outcome(6_000);
        world.say(join(Some(passphrase)));
        last = world.outcome(9_000);
        if matches!(last, Some(Outcome::Joined { .. })) {
            break;
        }
    }
    last
}

/// The numbers of the packets that arrived.
fn numbers(world: &World) -> Vec<u32> {
    let number =
        |(_, payload): &(u16, Vec<u8>)| u32::from_le_bytes(payload[..].try_into().unwrap());
    world.radio.delivered.iter().map(number).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn it_joins_and_keeps_order_in_bad_air(
        weather in weather(),
        seed: u64,
        guarded: bool,
        five: bool,
    ) {
        let channel = if five { 36 } else { 6 };
        let config = if guarded { protected(1, channel) } else { config(1, channel) };
        let mut world = World::new(station(), vec![AccessPoint::new(config)], seed);
        world.weather = weather;
        let outcome = insist(&mut world, PASSPHRASE, 8);
        let stands = matches!(outcome, Some(Outcome::Joined { .. }));
        prop_assert!(stands, "{:?}", outcome);
        // Data while the keys change underneath.
        for number in 0u32..120 {
            let now = world.now;
            match number {
                40 => world.points[0].rekey_group(now),
                80 => world.points[0].rekey_pair(now),
                _ => {}
            }
            world.points[0].send_data(0x0800, &number.to_le_bytes(), number % 5 == 0);
            world.radio.send(0x0800, &number.to_le_bytes());
            world.run(25);
        }
        // To one and to all are two orders; each by itself never goes back.
        let (all, one): (Vec<u32>, Vec<u32>) = numbers(&world).iter().partition(|n| *n % 5 == 0);
        prop_assert!(all.is_sorted_by(|a, b| a < b) && one.is_sorted_by(|a, b| a < b));
        // The last message of the pair key's renewal may be lost: then the two sides hold
        // different keys and cannot say so. It must come out, and a new join must stand.
        world.weather = Weather::default();
        for _ in 0..80 {
            world.radio.send(0x0800, b"is somebody there");
            world.run(100);
        }
        let lost = |outcome: &Outcome| matches!(outcome, Outcome::Lost(_));
        if !world.radio.outcomes.is_empty() {
            prop_assert!(weather.lost > 0 && world.radio.outcomes.iter().all(lost));
            world.radio.outcomes.clear();
            let stands = matches!(insist(&mut world, PASSPHRASE, 1), Some(Outcome::Joined { .. }));
            prop_assert!(stands);
            world.run(20);
        }
        works(&mut world);
    }

    #[test]
    fn test_reject_wrong_passphrase_in_any_air(weather in weather(), seed: u64) {
        let mut world = World::new(station(), vec![AccessPoint::new(config(1, 6))], seed);
        world.weather = weather;
        let outcome = insist(&mut world, "correct horse batterx", 3);
        let joined = matches!(outcome, Some(Outcome::Joined { .. }));
        prop_assert!(!joined);
        prop_assert!(world.radio.installed.is_empty() && !world.radio.port);
        if weather.lost == 0 {
            prop_assert_eq!(outcome, Some(Outcome::Failed(Failure::WrongKey)));
        }
        clean(&world);
    }

    #[test]
    fn aggregates_arrive_whole_and_in_order(
        late in 0u16..700,
        twice in 0u16..300,
        seed: u64,
        size in 8u16..=64,
        gone in prop::collection::btree_set(0u32..200, 0..6),
        says: bool,
    ) {
        let mut world = joined(protected(1, 36));
        prop_assert!(!world.radio.sends_aggregates, "a legacy partner takes none");
        world.points[0].offer_aggregates(size);
        world.run(10);
        prop_assert!(world.points[0].aggregates_granted);
        world.radio.delivered.clear();
        world.set_chance(seed);
        // Held up by less than the sender's window: it does not run further ahead than that.
        world.weather = Weather { lost: 0, twice, late, delay: 6 };
        for number in 0u32..200 {
            let lost = gone.contains(&number);
            world.points[0].send_in_flow(&number.to_le_bytes(), lost);
            if lost && says {
                world.weather = Weather::default();
                world.run(20);
                world.points[0].give_up();
            }
            world.run(1);
            world.weather = Weather { lost: 0, twice, late, delay: 6 };
        }
        world.run(500);
        let want: Vec<u32> = (0..200).filter(|number| !gone.contains(number)).collect();
        prop_assert_eq!(numbers(&world), want);
        world.weather = Weather::default();
        works(&mut world);
    }
}
