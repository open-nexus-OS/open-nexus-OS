// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a connection that stands, and what may end it: new keys, a forged goodbye, an access
//! point that restarts, moves or goes silent.

mod common;

use common::{clean, config, join, joined, protected, scan, works, NAME, PASSPHRASE, STATION};
use nexus_wlan::addr::Addr;
use nexus_wlan::receive::Drop;
use nexus_wlan::scan::AWAY_MAX;
use nexus_wlan::station::{Event, Loss, Outcome};
use nexus_wlan_model::access_point::{AccessPoint, Config};
use nexus_wlan_model::air::{World, MILLISECOND};

const LOST: fn(Loss) -> Option<Outcome> = |loss| Some(Outcome::Lost(loss));

/// A deauthentication anybody could send.
fn forged(world: &World, to: Addr, reason: u8) -> Vec<u8> {
    let point = world.points[0].config.addr;
    [&[0xc0, 0, 0, 0][..], &to.0, &point.0, &point.0, &[0, 0, reason, 0]].concat()
}

fn channel(world: &World) -> u8 {
    world.points[0].config.channel
}

#[test]
fn the_groups_keys_change_under_the_connection() {
    for point in [config(1, 6), protected(1, 36)] {
        let mut world = joined(point);
        for round in 1..=4 {
            let now = world.now;
            world.points[0].rekey_group(now);
            world.run(50);
            assert_eq!(world.points[0].counts.rekeys, round);
            works(&mut world);
        }
    }
}

#[test]
fn the_pair_key_changes_under_the_connection() {
    let mut world = joined(protected(1, 36));
    let before = world.points[0].traffic_key();
    let now = world.now;
    world.points[0].rekey_pair(now);
    world.run(50);
    assert_eq!(world.points[0].counts.handshakes, 2);
    assert_ne!(world.points[0].traffic_key(), before);
    works(&mut world);
}

#[test]
fn a_renewal_that_breaks_the_connection_is_found_out() {
    // The access point never gets the last message of the renewal: it repeats the third under the
    // old key, which the station has replaced, and forgets the station in the end.
    for point in [config(1, 6), protected(1, 36)] {
        let mut world = joined(point);
        world.points[0].fourth_lost = u8::MAX;
        let now = world.now;
        world.points[0].rekey_pair(now);
        let mut left = 100;
        while world.radio.outcomes.is_empty() && left > 0 {
            world.radio.send(0x0800, b"is somebody there");
            world.run(100);
            left -= 1;
        }
        assert!(matches!(world.outcome(1), Some(Outcome::Lost(_))));
        world.points[0].fourth_lost = 0;
        scan(&mut world);
        world.say(join(Some(PASSPHRASE)));
        assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
        world.run(20);
        works(&mut world);
    }
}

#[test]
fn a_connection_that_ends_leaves_nothing_behind_and_comes_back() {
    for point in [config(1, 6), protected(1, 36)] {
        let mut world = joined(point);
        world.points[0].throw_out(5);
        assert_eq!(world.outcome(100), LOST(Loss::Told(5)));
        assert!(!world.radio.port);
        world.radio.send(0x0800, b"nobody hears this");
        scan(&mut world);
        world.say(join(Some(PASSPHRASE)));
        assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
        world.run(20);
        works(&mut world);
    }
}

#[test]
fn leaving_says_goodbye() {
    for point in [config(1, 6), protected(1, 36)] {
        let mut world = joined(point);
        world.say(Event::Leave);
        world.run(20);
        assert_eq!(world.points[0].counts.goodbyes, 1);
        assert!(!world.radio.port && world.radio.outcomes.is_empty());
        clean(&world);
    }
}

#[test]
fn test_reject_unprotected_deauthentication_when_management_frames_are_protected() {
    for to in [STATION, Addr::BROADCAST] {
        for reason in [1, 6, 7] {
            let mut world = joined(protected(1, 36));
            for _ in 0..20 {
                let frame = forged(&world, to, reason);
                world.inject(36, frame);
                world.run(30);
            }
            assert!(world.radio.outcomes.is_empty(), "thrown out by a forged frame");
            works(&mut world);
        }
    }
    // Without the protection nobody can tell, and the station does what it is told.
    let mut world = joined(config(1, 36));
    let frame = forged(&world, STATION, 7);
    world.inject(36, frame);
    assert_eq!(world.outcome(100), LOST(Loss::Told(7)));
}

#[test]
fn a_goodbye_to_all_counts_when_it_proves_itself() {
    let mut world = joined(protected(1, 36));
    world.points[0].throw_all_out(3);
    assert_eq!(world.outcome(100), LOST(Loss::Told(3)));
}

#[test]
fn an_access_point_that_forgot_us_is_found_out() {
    let mut world = joined(protected(1, 36));
    world.points[0].forget();
    let frame = forged(&world, STATION, 7);
    world.inject(36, frame);
    let before = world.now;
    assert_eq!(world.outcome(3_000), LOST(Loss::Silent), "it does not answer the question");
    assert!((900..1_200).contains(&((world.now - before) / 1_000_000)));
}

#[test]
fn the_access_points_own_question_is_answered() {
    let mut world = joined(protected(1, 36));
    world.points[0].ask(0x1234);
    world.run(20);
    assert_eq!(world.points[0].counts.query_answers, 1);
}

#[test]
fn an_access_point_that_goes_silent_is_asked_and_then_given_up() {
    let mut world = joined(config(1, 6));
    world.points[0].off = true;
    world.run(1_150);
    assert!(world.radio.outcomes.is_empty());
    world.points[0].off = false;
    world.run(500);
    let point = world.points[0].config.addr;
    let asked = |(_, _, frame): &(u64, u8, Vec<u8>)| frame[0] == 0x40 && frame[4..10] == point.0;
    assert!(world.sent.iter().any(asked), "it was asked");
    works(&mut world);
    world.points[0].off = true;
    let before = world.now;
    assert_eq!(world.outcome(3_000), LOST(Loss::Silent));
    assert!((world.now - before) / 1_000_000 < 1_600);
}

#[test]
fn a_channel_switch_is_followed() {
    for (quiet, to) in [(true, 48), (false, 11), (true, 100)] {
        let mut world = joined(config(1, 36));
        world.points[0].switch_channel(to, 3, quiet);
        world.run(1_000);
        assert!(world.radio.outcomes.is_empty(), "{:?}", world.radio.outcomes);
        assert_eq!((channel(&world), world.radio.channel().unwrap().number()), (to, to));
        works(&mut world);
    }
}

#[test]
fn a_quiet_switch_silences_the_station_at_once() {
    let mut world = joined(protected(1, 36));
    world.points[0].switch_channel(48, 5, true);
    world.run(150);
    let before = world.sent.len();
    assert!(!world.radio.port);
    world.radio.send(0x0800, b"held back");
    // Even a question of the access point's own stays without an answer there.
    world.points[0].ask(1);
    world.run(200);
    assert!(world.sent[before..].iter().all(|(_, channel, _)| *channel != 36));
    clean(&world);
}

#[test]
fn a_switch_to_where_the_rules_forbid_it_ends_the_connection() {
    // No country knows a channel of that number.
    let mut world = joined(config(1, 36));
    world.points[0].switch_channel(196, 2, true);
    assert_eq!(world.outcome(1_000), LOST(Loss::Moved));
    // And an access point that never arrives where it said it goes.
    let mut world = joined(config(1, 36));
    world.points[0].switch_channel(48, 1, true);
    world.run(150);
    world.points[0].off = true;
    assert_eq!(world.outcome(4_000), LOST(Loss::Moved));
    clean(&world);
}

#[test]
fn a_scan_does_not_end_the_connection() {
    let mut world = joined(config(1, 36));
    scan(&mut world);
    world.run(300);
    works(&mut world);
}

/// A packet every 10 ms from the access point, while every other channel is listened to: the
/// station is never away for longer than one stop, and it hears the neighbour all the same.
#[test]
fn a_scan_leaves_the_connection_no_longer_than_one_stop() {
    let mut world = joined(config(1, 36));
    world.points.push(AccessPoint::new(config(2, 149)));
    world.radio.delivered.clear();
    world.say(Event::Scan);
    let (mut last, mut longest, began) = (world.now, 0, world.now);
    while world.radio.outcomes.is_empty() && world.now < began + 9_000 * MILLISECOND {
        world.points[0].send_data(0x0800, b"tick", false);
        world.run(10);
        if !world.radio.delivered.is_empty() {
            world.radio.delivered.clear();
            longest = longest.max(world.now - last);
            last = world.now;
        }
    }
    let away = u64::from(AWAY_MAX) * MILLISECOND;
    assert!(longest > 0 && longest <= away, "away for {longest} ns");
    assert!(world.now - last <= away, "it came back");
    assert_eq!(world.radio.outcomes, [Outcome::Scanned]);
    let rows = world.radio.station.table().rows();
    assert!(rows.iter().any(|row| row.channel.number() == 149), "the neighbour is in the list");
}

#[test]
fn test_reject_reinstall_on_repeated_message_three() {
    // The fourth message is lost twice: the access point sends the third again, and it is valid.
    for point in [config(1, 6), protected(1, 36)] {
        let mut world = common::world(vec![point]);
        world.points[0].fourth_lost = 2;
        scan(&mut world);
        world.say(join(Some(PASSPHRASE)));
        assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
        let installed = world.radio.installed.len();
        world.radio.send(0x0800, b"sent under the key, not heard yet");
        world.run(2_500);
        assert_eq!((world.points[0].counts.handshakes, world.points[0].fourth_lost), (1, 0));
        assert_eq!(world.radio.installed.len(), installed);
        works(&mut world);
    }
    let mut world = joined(protected(1, 36));
    let installed = world.radio.installed.len();
    // Every frame of the handshake again, as somebody recorded it.
    for frame in std::mem::take(&mut world.points[0].recorded) {
        world.inject(36, frame);
        world.run(5);
    }
    assert_eq!(world.radio.installed.len(), installed);
    works(&mut world);
}

#[test]
fn test_reject_replayed_frame_of_the_network() {
    let mut world = joined(config(1, 6));
    world.points[0].recorded.clear();
    world.points[0].send_data(0x0800, b"once", false);
    world.points[0].send_data(0x0800, b"to all once", true);
    world.run(10);
    let recorded = world.points[0].recorded.clone();
    let delivered = world.radio.delivered.len();
    recorded.into_iter().for_each(|frame| world.inject(6, frame));
    world.run(10);
    assert_eq!(world.radio.delivered.len(), delivered);
    assert!(world.radio.dropped.contains(&Drop::Replayed));
}

#[test]
fn a_neighbour_with_the_same_name_changes_nothing() {
    let mut world = joined(config(1, 36));
    let other = Config::new(9, NAME, Some("another passphrase"), 36);
    world.points.push(nexus_wlan_model::access_point::AccessPoint::new(other));
    world.run(500);
    world.points[1].throw_all_out(3);
    world.run(50);
    assert!(world.radio.outcomes.is_empty());
    works(&mut world);
}
