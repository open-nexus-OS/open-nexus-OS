// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a scan, a join and what can go wrong on the way, against the model access point.

mod common;

use common::{clean, config, join, joined, protected, scan, works, world, NAME, PASSPHRASE};
use nexus_wlan::record::Failure;
use nexus_wlan::regulatory::Band;
use nexus_wlan::scan::Security;
use nexus_wlan::station::Outcome;
use nexus_wlan_model::access_point::{Config, Protection};

const FAILED: fn(Failure) -> Option<Outcome> = |failure| Some(Outcome::Failed(failure));

#[test]
fn a_wpa2_network_is_joined_on_both_bands() {
    for (channel, band) in [(6, Band::Two), (36, Band::Five), (100, Band::Five)] {
        let mut world = world(vec![config(1, channel)]);
        scan(&mut world);
        let networks = world.radio.station.table().networks();
        assert_eq!((networks.len(), networks[0].security), (1, Security::Passphrase));
        world.say(join(Some(PASSPHRASE)));
        assert_eq!(world.outcome(2_000), Some(Outcome::Joined { band, signal: -50 }));
        world.run(20);
        works(&mut world);
        assert_eq!(world.points[0].counts.handshakes, 1);
    }
}

#[test]
fn a_network_with_protected_management_frames_is_joined() {
    for protection in [Protection::Offered, Protection::Required] {
        let world = joined(Config { protection, ..protected(1, 36) });
        assert_eq!(world.points[0].counts.handshakes, 1);
    }
    joined(Config { protection: Protection::Offered, ..config(1, 36) });
}

#[test]
fn an_open_network_is_joined() {
    let world = joined(Config::new(1, NAME, None, 11));
    assert!(world.radio.installed.is_empty());
}

#[test]
fn test_reject_wrong_passphrase() {
    let mut world = world(vec![config(1, 36), Config { signal: -60, ..config(2, 6) }]);
    scan(&mut world);
    world.say(join(Some("correct horse batterx")));
    assert_eq!(world.outcome(8_000), FAILED(Failure::WrongKey));
    // The second access point of the same network is not asked with the same key.
    assert_eq!(world.points[1].counts.associations, 0);
    assert!(world.radio.installed.is_empty() && !world.radio.port);
    clean(&world);
}

#[test]
fn test_reject_join_of_a_tkip_only_network() {
    let element =
        vec![48, 20, 1, 0, 0, 0x0f, 0xac, 2, 1, 0, 0, 0x0f, 0xac, 2, 1, 0, 0, 0x0f, 0xac, 2, 0, 0];
    let mut world = world(vec![Config { element: Some(element), ..config(1, 6) }]);
    scan(&mut world);
    assert_eq!(world.radio.station.table().networks()[0].security, Security::Unsupported);
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(2_000), FAILED(Failure::NotInReach));
    assert_eq!(world.points[0].counts.associations, 0);
}

#[test]
fn the_next_access_point_is_tried_when_one_refuses() {
    let mut world = world(vec![config(1, 36), Config { signal: -70, ..config(2, 40) }]);
    world.points[0].refuse = Some(17);
    scan(&mut world);
    world.say(join(Some(PASSPHRASE)));
    let band = Band::Five;
    assert_eq!(world.outcome(2_000), Some(Outcome::Joined { band, signal: -70 }));
    world.run(20);
    works(&mut world);
}

#[test]
fn a_refusal_and_a_silence_are_told_apart() {
    let mut world = world(vec![config(1, 36)]);
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(100), FAILED(Failure::NotInReach), "nothing was heard yet");
    scan(&mut world);
    world.points[0].refuse = Some(17);
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(2_000), FAILED(Failure::Refused));
    world.points[0].off = true;
    let before = world.now;
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(2_000), FAILED(Failure::Timeout));
    assert_eq!((world.now - before) / 1_000_000, 600, "three tries, 200 ms each");
    clean(&world);
}

#[test]
fn an_access_point_that_still_holds_our_keys_is_come_back_to() {
    let mut world = joined(protected(1, 36));
    // The station restarts without a word; the access point still counts it in.
    let fresh = nexus_wlan_model::radio::Radio::new(common::station());
    world.radio = fresh;
    scan(&mut world);
    let before = world.now;
    world.say(join(Some(PASSPHRASE)));
    assert!(matches!(world.outcome(4_000), Some(Outcome::Joined { .. })));
    assert!((world.now - before) / 1_000_000 >= 300, "it was told to come back");
    world.run(20);
    works(&mut world);
}

#[test]
fn a_network_that_names_no_country_is_joined_only_where_the_world_may_send() {
    let nameless = |channel| Config { country: None, ..config(1, channel) };
    joined(nameless(6));
    let mut world = world(vec![nameless(36)]);
    scan(&mut world);
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(2_000), FAILED(Failure::Rules));
    assert!(world.sent.iter().all(|(_, channel, _)| *channel != 36));
    clean(&world);
}

#[test]
fn test_reject_forged_first_message_that_breaks_the_join() {
    // Anybody can send the first message of the key handshake. Here somebody sends one, with a
    // number of their own, right behind each true one: the join must not end as "wrong key".
    let mut world = world(vec![config(1, 36)]);
    scan(&mut world);
    world.points[0].recorded.clear();
    world.say(join(Some(PASSPHRASE)));
    let first = |frame: &Vec<u8>| frame.len() == 24 + 8 + 99 && frame[30..32] == [0x88, 0x8e];
    assert!(world.run_until(100, |world| world.points[0].recorded.iter().any(first)));
    let mut forged = world.points[0].recorded.iter().find(|frame| first(frame)).unwrap().clone();
    for other in 1..=5 {
        forged[24 + 8 + 17..][..32].fill(other);
        world.inject(36, forged.clone());
    }
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    world.run(20);
    works(&mut world);
}
