// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the look (RFC-0136): after a loss the station listens where the network stood, under
//! the same rules as a scan, takes no row off its table, and joins only what it just heard.

mod common;

use common::*;
use nexus_wlan::record::Failure;
use nexus_wlan::station::{Event, Loss, Outcome, LOOK_STOPS};
use nexus_wlan_model::access_point::Config;
use nexus_wlan_model::air::World;

/// Joined to one of `points`, which then falls silent until the station says so. With the world,
/// which one it was.
fn lost(points: Vec<Config>) -> (World, usize) {
    let mut world = world(points);
    scan(&mut world);
    world.say(join(Some(PASSPHRASE)));
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    world.run(20);
    let at = world.points.iter().position(|point| point.in_use()).unwrap();
    world.points[at].off = true;
    assert_eq!(world.outcome(10_000), Some(Outcome::Lost(Loss::Silent)));
    assert!(world.radio.station.watches());
    (world, at)
}

/// Looks, and gives the channels it stopped on.
fn look(world: &mut World) -> Vec<u8> {
    world.radio.stops.clear();
    world.say(Event::Look);
    assert_eq!(world.outcome(1_000), Some(Outcome::Scanned));
    let mut channels: Vec<u8> =
        world.radio.stops.iter().map(|stop| stop.channel.number()).collect();
    channels.sort_unstable();
    channels
}

#[test]
fn a_look_stops_only_where_the_network_stood_and_takes_no_row_off_the_table() {
    let other = Config::new(3, "another", Some("of somebody else"), 11);
    let (mut world, _) = lost(vec![config(1, 6), config(2, 1), other]);
    let rows = world.radio.station.table().rows().len();
    assert_eq!(rows, 3);
    // Long after: a scan would drop what it did not hear, a look does not.
    world.run(60_000);
    let began = world.now;
    assert_eq!(look(&mut world), [1, 6], "the two channels of the lost network, not the third");
    assert!(world.now - began < 500_000_000, "a look of {} ms", (world.now - began) / 1_000_000);
    assert_eq!(world.radio.station.table().rows().len(), rows);
    assert_eq!(world.radio.broken, [""; 0]);
}

#[test]
fn test_reject_join_of_a_row_not_heard_in_this_look() {
    let (mut world, silent) = lost(vec![config(1, 6), config(2, 1)]);
    let (gone, there) =
        (world.points[silent].config.channel, world.points[1 - silent].config.channel);
    // Both rows stand in the table, both from before the loss: the join takes neither.
    assert_eq!(world.radio.station.table().rows().len(), 2);
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(1_000), Some(Outcome::Failed(Failure::NotInReach)));
    // The look hears the access point that is still there, and that one alone is joined.
    look(&mut world);
    let from = world.sent.len();
    world.say(join(Some(PASSPHRASE)));
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    world.run(20);
    let on = |channel: u8| world.sent[from..].iter().filter(|(_, at, _)| *at == channel).count();
    assert!(on(gone) == 0 && on(there) > 0, "nothing is sent to the one that was not heard");
    assert!(world.points[1 - silent].in_use());
    assert_eq!(world.radio.broken, [""; 0]);
}

#[test]
fn a_stopped_look_does_not_make_old_rows_new() {
    let (mut world, at) = lost(vec![config(1, 6)]);
    world.say(Event::Look);
    // The join stops the look before it heard anything: the row from before the loss is no
    // candidate, though a look ended.
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(1_000), Some(Outcome::Scanned));
    assert_eq!(world.outcome(1_000), Some(Outcome::Failed(Failure::NotInReach)));
    world.points[at].off = false;
    world.run(300);
    look(&mut world);
    world.say(join(Some(PASSPHRASE)));
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
}

#[test]
fn a_look_on_a_radar_channel_only_listens_first() {
    // Channel 100 is a radar channel in this country: no frame there before a beacon is heard.
    let (mut world, at) = lost(vec![config(1, 100)]);
    let from = world.sent.len();
    assert_eq!(look(&mut world), [100]);
    assert!(!world.radio.stops[0].ask && world.radio.stops[0].stay > 102, "listens a beacon long");
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(1_000), Some(Outcome::Failed(Failure::NotInReach)));
    assert_eq!(world.sent.len(), from, "nothing was sent on the radar channel");
    // It is back: its beacon is heard in this look, and only then the station sends there.
    world.points[at].off = false;
    assert_eq!(look(&mut world), [100]);
    assert!(!world.radio.stops[0].ask, "what an earlier look heard does not count");
    assert_eq!(world.sent.len(), from, "the look itself sent nothing");
    world.say(join(Some(PASSPHRASE)));
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    assert_eq!(world.radio.broken, [""; 0]);
}

#[test]
fn a_look_has_at_most_four_stops_and_a_scan_takes_its_place() {
    let channels = [36, 1, 6, 11, 40, 44];
    let points = channels.iter().zip(1..).map(|(channel, last)| config(last, *channel)).collect();
    let (mut world, at) = lost(points);
    let stops = look(&mut world);
    assert_eq!(stops.len(), LOOK_STOPS);
    assert!(stops.contains(&world.points[at].config.channel), "where it was joined: {stops:?}");
    // A scan asked for while a look runs: the look ends, the scan runs, one end is said.
    world.say(Event::Look);
    world.say(Event::Scan);
    assert_eq!(world.outcome(6_000), Some(Outcome::Scanned));
    assert!(world.radio.stops.len() > 10, "everything was scanned");
    world.run(500);
    assert_eq!(world.radio.outcomes, []);
    assert_eq!(world.radio.broken, [""; 0]);
}
