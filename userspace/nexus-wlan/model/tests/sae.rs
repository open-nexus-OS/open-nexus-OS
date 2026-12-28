// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: WPA3 against the model access point, whose side of the exchange is written on its
//! own: alone and beside WPA2, a token demanded first, a wrong password, lost frames, and every
//! way a join must not become a weaker one.

mod common;

use common::{clean, config, join, join_saved, scan, works, world, PASSPHRASE};
use nexus_wlan::record::Failure;
use nexus_wlan::regulatory::Band;
use nexus_wlan::scan::Security;
use nexus_wlan::station::Outcome;
use nexus_wlan_model::access_point::{Config, Protection, Sae};
use nexus_wlan_model::air::World;

const NAME: &str = common::NAME;
const FAILED: fn(Failure) -> Option<Outcome> = |failure| Some(Outcome::Failed(failure));
const WRONG: &str = "correct horse batterx";

fn wpa3(last: u8, channel: u8) -> Config {
    Config::wpa3(last, NAME, PASSPHRASE, channel)
}

fn mixed(last: u8, channel: u8) -> Config {
    Config::mixed(last, NAME, PASSPHRASE, channel)
}

/// A scan and a join of the network saved as `saved` with `passphrase`.
fn asked(points: Vec<Config>, saved: Security, passphrase: &str) -> World {
    let mut world = world(points);
    scan(&mut world);
    world.say(join_saved(saved, passphrase));
    world
}

/// The authentication frames the station sent, as their algorithm numbers.
fn authentications(world: &World) -> Vec<u16> {
    let frames = world.sent.iter().filter(|(_, _, frame)| frame[0] == 0xb0);
    frames.map(|(_, _, frame)| u16::from_le_bytes([frame[24], frame[25]])).collect()
}

/// The connection carries data both ways.
fn stands(world: &mut World) {
    world.run(20);
    works(world);
}

/// Nothing of a connection stands: no key in the radio, the port closed, nobody associated.
#[track_caller]
fn nothing_stands(world: &World) {
    assert!(world.radio.installed.is_empty() && !world.radio.port);
    assert!(world.points.iter().all(|point| !point.in_use()));
    clean(world);
}

#[test]
fn a_wpa3_network_is_joined_on_both_bands() {
    for (channel, band) in [(6, Band::Two), (36, Band::Five)] {
        let mut world = asked(vec![wpa3(1, channel)], Security::Sae, PASSPHRASE);
        let networks = world.radio.station.table().networks();
        assert_eq!(
            (networks.len(), networks[0].security, networks[0].sae),
            (1, Security::Sae, true)
        );
        assert_eq!(world.radio.station.enters(), Some(Security::Sae));
        assert_eq!(world.outcome(2_000), Some(Outcome::Joined { band, signal: -50 }));
        stands(&mut world);
        let counts = &world.points[0].counts;
        assert_eq!((counts.exchanges, counts.handshakes, counts.wrong_checks), (1, 1, 0));
        // One commit and one confirm, and never the frame of a network without a password.
        assert_eq!(authentications(&world), [3, 3]);
    }
}

#[test]
fn beside_wpa2_the_stronger_way_is_taken_by_who_holds_its_point() {
    // Saved with a passphrase: the vault holds the key and the point.
    let mut world = asked(vec![mixed(1, 36)], Security::Passphrase, PASSPHRASE);
    let networks = world.radio.station.table().networks();
    assert_eq!((networks[0].security, networks[0].sae), (Security::Passphrase, true));
    assert_eq!(world.radio.station.enters(), Some(Security::Sae));
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    stands(&mut world);
    assert_eq!((world.points[0].counts.exchanges, world.points[0].counts.handshakes), (1, 1));

    // Saved as a key of 64 digits, or before this station knew WPA3: the key alone, so WPA2.
    let mut world = common::world(vec![mixed(1, 36)]);
    scan(&mut world);
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.radio.station.enters(), Some(Security::Passphrase));
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    stands(&mut world);
    assert_eq!((world.points[0].counts.exchanges, world.points[0].counts.handshakes), (0, 1));
    assert_eq!(authentications(&world), [0]);

    // Saved as WPA3, the same network is joined where it offers WPA3.
    let mut world = asked(vec![mixed(1, 36)], Security::Sae, PASSPHRASE);
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    stands(&mut world);
    assert_eq!(world.points[0].counts.exchanges, 1);
}

#[test]
fn a_token_demanded_first_is_carried_back() {
    for tokens in [1, 2] {
        let sae = Sae { tokens, ..Sae::default() };
        let mut world = asked(vec![Config { sae, ..wpa3(1, 36) }], Security::Sae, PASSPHRASE);
        assert!(matches!(world.outcome(3_000), Some(Outcome::Joined { .. })), "{tokens}");
        stands(&mut world);
        assert_eq!(authentications(&world).len(), usize::from(tokens) + 2);
        // Every commit of the join is the same one: the scalars are drawn once.
        let sent = world.sent.iter().map(|(_, _, frame)| frame);
        let commits: Vec<_> = sent.filter(|frame| frame[0] == 0xb0 && frame.len() >= 128).collect();
        assert_eq!(commits.len(), usize::from(tokens) + 1);
        assert!(commits.windows(2).all(|pair| pair[0][24..128] == pair[1][24..128]));
    }
}

#[test]
fn test_reject_endless_token_demands() {
    let sae = Sae { tokens: 200, ..Sae::default() };
    let mut world = asked(vec![Config { sae, ..wpa3(1, 36) }], Security::Sae, PASSPHRASE);
    assert_eq!(world.outcome(8_000), FAILED(Failure::Refused));
    assert_eq!(authentications(&world).len(), 3, "the tries bound it");
    assert_eq!(world.points[0].counts.associations, 0);
    nothing_stands(&world);
}

#[test]
fn test_reject_wrong_password_of_a_wpa3_network() {
    let other = Config { signal: -60, ..wpa3(2, 6) };
    let mut world = asked(vec![wpa3(1, 36), other], Security::Sae, WRONG);
    assert_eq!(world.outcome(8_000), FAILED(Failure::WrongKey));
    let counts = &world.points[0].counts;
    assert_eq!((counts.exchanges, counts.associations, counts.handshakes), (0, 0, 0));
    assert!(counts.wrong_checks >= 1);
    // The second access point of the same network is not asked with the same password.
    assert_eq!(world.points[1].counts.wrong_checks, 0);
    nothing_stands(&world);
}

#[test]
fn test_reject_group_refused() {
    let sae = Sae { refuses_group: true, ..Sae::default() };
    let mut world = asked(vec![Config { sae, ..wpa3(1, 36) }], Security::Sae, PASSPHRASE);
    assert_eq!(world.outcome(8_000), FAILED(Failure::Unsupported));
    assert_eq!(authentications(&world), [3], "no second group is offered: there is one");
    nothing_stands(&world);
}

#[test]
fn test_reject_sae_without_protected_management_frames() {
    // Alone it is a network this station cannot join, and says so before a frame is sent.
    let unprotected = Config { protection: Protection::Off, ..wpa3(1, 36) };
    let mut world = asked(vec![unprotected], Security::Sae, PASSPHRASE);
    assert_eq!(world.radio.station.table().networks()[0].security, Security::Unsupported);
    assert_eq!(world.outcome(2_000), FAILED(Failure::NotInReach));
    assert_eq!(authentications(&world), [0u16; 0]);
    // Beside WPA2 it is a WPA2 network: joined that way by who saved it so, by nobody as WPA3.
    let unprotected = || Config { protection: Protection::Off, ..mixed(1, 36) };
    let mut world = asked(vec![unprotected()], Security::Passphrase, PASSPHRASE);
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    assert_eq!((world.points[0].counts.exchanges, authentications(&world)), (0, vec![0]));
    let mut world = asked(vec![unprotected()], Security::Sae, PASSPHRASE);
    assert_eq!(world.outcome(2_000), FAILED(Failure::NotInReach));
    assert_eq!(authentications(&world), [0u16; 0]);
    // An access point that takes the exchange and then an association without protection does
    // not get one from us: ours always says "required".
    let mut world = asked(vec![wpa3(1, 36)], Security::Sae, PASSPHRASE);
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    let request = world.sent.iter().map(|(_, _, frame)| frame).find(|frame| frame[0] == 0x00);
    let body = &request.unwrap()[24 + 4..];
    let element = nexus_wlan::ie::find(body, 48, 2..=255).unwrap().whole;
    assert_eq!((element[19], element[20] & 0xc0), (8, 0xc0));
    assert_eq!(nexus_wlan::ie::find(body, 244, 1..=255).unwrap().whole, [244, 1, 0x20]);
}

#[test]
fn test_reject_sae_without_hash_to_element() {
    let sae = Sae { without_hash_to_element: true, ..Sae::default() };
    let point = Config { sae: sae.clone(), ..wpa3(1, 36) };
    let mut world = asked(vec![point], Security::Sae, PASSPHRASE);
    assert_eq!(world.outcome(2_000), FAILED(Failure::NotInReach));
    assert_eq!(authentications(&world), [0u16; 0]);
    // Beside WPA2: the older way, never the other method of WPA3.
    let point = Config { sae, ..mixed(1, 36) };
    let mut world = asked(vec![point], Security::Passphrase, PASSPHRASE);
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    assert_eq!((world.points[0].counts.exchanges, authentications(&world)), (0, vec![0]));
}

#[test]
fn test_reject_wpa2_join_of_a_network_saved_as_wpa3() {
    // An access point with the network's name and password that offers WPA2 alone: an older one
    // of the same network, or somebody who wants the weaker handshake to work on.
    let mut world = asked(vec![config(1, 36)], Security::Sae, PASSPHRASE);
    assert_eq!(world.outcome(2_000), FAILED(Failure::NotInReach));
    assert_eq!(authentications(&world), [0u16; 0]);
    assert_eq!(world.points[0].counts.associations, 0);
    nothing_stands(&world);
    // With the true one beside it, stronger: the true one is joined, the other never asked.
    let near = Config { signal: -30, ..config(2, 6) };
    let mut world = asked(vec![near, wpa3(1, 36)], Security::Sae, PASSPHRASE);
    assert!(matches!(world.outcome(2_000), Some(Outcome::Joined { .. })));
    assert_eq!((world.points[0].counts.associations, world.points[1].counts.exchanges), (0, 1));
    // And a save that left the key of WPA2 alone does not open a network of WPA3 alone.
    let mut world = common::world(vec![wpa3(1, 36)]);
    scan(&mut world);
    world.say(join(Some(PASSPHRASE)));
    assert_eq!(world.outcome(2_000), FAILED(Failure::Unsupported));
    assert_eq!(authentications(&world), [0u16; 0]);
    nothing_stands(&world);
}

#[test]
fn test_reject_wpa2_after_a_failed_sae_on_the_same_access_point() {
    // The vault holds the key AND the point, the access point offers both ways, and WPA3's
    // fails in each way it can. The key of WPA2 is never tried there in the same attempt.
    let ways = [
        (Sae { refuses_group: true, ..Sae::default() }, PASSPHRASE, Failure::Unsupported),
        (Sae { tokens: 200, ..Sae::default() }, PASSPHRASE, Failure::Refused),
        (Sae::default(), WRONG, Failure::WrongKey),
    ];
    for (sae, passphrase, failure) in ways {
        let point = Config { sae, ..mixed(1, 36) };
        let mut world = asked(vec![point], Security::Passphrase, passphrase);
        assert_eq!(world.outcome(8_000), FAILED(failure));
        assert!(authentications(&world).iter().all(|algorithm| *algorithm == 3), "{failure:?}");
        let counts = &world.points[0].counts;
        assert_eq!((counts.associations, counts.handshakes), (0, 0), "{failure:?}");
        nothing_stands(&world);
    }
    // Silence: no commit is answered.
    let mut world = asked(vec![mixed(1, 36)], Security::Passphrase, PASSPHRASE);
    world.points[0].off = true;
    assert_eq!(world.outcome(8_000), FAILED(Failure::Timeout));
    assert_eq!(authentications(&world), [3, 3, 3]);
    nothing_stands(&world);
}

#[test]
fn test_reject_third_message_with_another_extension_element() {
    // None at all, one that no longer says "hash-to-element", one with more in it.
    for extension in [vec![], vec![244, 1, 0x00], vec![244, 2, 0x20, 0x00]] {
        let sae = Sae { third_extension: Some(extension.clone()), ..Sae::default() };
        let mut world = asked(vec![Config { sae, ..wpa3(1, 36) }], Security::Sae, PASSPHRASE);
        assert_eq!(world.outcome(8_000), FAILED(Failure::Refused), "{extension:?}");
        assert_eq!(world.points[0].counts.handshakes, 0);
        assert!(world.radio.installed.is_empty() && !world.radio.port);
        clean(&world);
    }
}

#[test]
fn a_join_in_bad_air_ends_by_itself_and_breaks_no_rule() {
    let mut joined = 0;
    for seed in 0..40u64 {
        let mut world = world(vec![wpa3(1, 36)]);
        scan(&mut world);
        world.set_chance(seed);
        world.weather.lost = 150;
        world.weather.twice = 200;
        world.say(join_saved(Security::Sae, PASSPHRASE));
        let outcome = world.outcome(20_000);
        match outcome {
            Some(Outcome::Joined { .. }) => joined += 1,
            // A proof of ours that was lost three times looks like one that did not hold.
            Some(Outcome::Failed(Failure::Timeout | Failure::WrongKey | Failure::Refused)) => {}
            other => panic!("seed {seed}: {other:?}"),
        }
        assert_eq!(world.points[0].counts.wrong_checks, 0, "seed {seed}");
        clean(&world);
    }
    assert!(joined >= 30, "{joined} of 40");
}
