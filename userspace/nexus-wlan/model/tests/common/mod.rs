// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what the suites share: a station, a join, a connection that stands.
#![allow(dead_code, reason = "each suite uses its part")]

use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::crypto::Secret;
use nexus_wlan::regulatory::Country;
use nexus_wlan::scan::Security;
use nexus_wlan::secret::{derive, Use};
use nexus_wlan::station::{Event, Join, Outcome, Radio, Station};
use nexus_wlan_model::access_point::{AccessPoint, Config, Protection};
use nexus_wlan_model::air::World;

pub const STATION: Addr = Addr([2, 0, 0, 0, 0, 0x51]);
pub const NAME: &str = "test-net";
pub const PASSPHRASE: &str = "correct horse battery";

pub fn station() -> Station {
    Station::new(Radio {
        window: 64,
        asks: true,
        country: Some(Country(*b"DE")),
        ..Radio::default()
    })
}

pub fn config(last: u8, channel: u8) -> Config {
    Config::new(last, NAME, Some(PASSPHRASE), channel)
}

pub fn protected(last: u8, channel: u8) -> Config {
    let protection = Protection::Required;
    let family = nexus_wlan::crypto::Family::Sha256;
    Config { protection, family, ..config(last, channel) }
}

pub fn join(passphrase: Option<&str>) -> Event<'static> {
    join_named(NAME, passphrase)
}

pub fn join_named(name: &str, passphrase: Option<&str>) -> Event<'static> {
    let key = passphrase.map(|p| derive(p.as_bytes(), name.as_bytes()).unwrap());
    let security = if key.is_some() { Security::Passphrase } else { Security::Open };
    let name = Name::new(name.as_bytes()).unwrap();
    let seed = Secret::new([7; 32]);
    Event::Join(Join { name, security, key, point: None, address: STATION, seed })
}

/// A join of the network saved as `security` with what a save of `passphrase` left in the
/// vault: the key and the point for WPA2, the point alone for WPA3.
pub fn join_saved(security: Security, passphrase: &str) -> Event<'static> {
    let saved = Use::derive(passphrase.as_bytes(), NAME.as_bytes(), security).unwrap();
    let name = Name::new(NAME.as_bytes()).unwrap();
    let seed = Secret::new([7; 32]);
    Event::Join(Join { name, security, key: saved.key, point: saved.point, address: STATION, seed })
}

pub fn world(points: Vec<Config>) -> World {
    World::new(station(), points.into_iter().map(AccessPoint::new).collect(), 0x5eed)
}

/// Scans, and checks that the scan ended.
pub fn scan(world: &mut World) {
    world.say(Event::Scan);
    assert_eq!(world.outcome(9_000), Some(Outcome::Scanned));
}

/// A world with a connection that stands.
pub fn joined(point: Config) -> World {
    let passphrase = point.key.as_ref().map(|_| PASSPHRASE);
    let mut world = world(vec![point]);
    scan(&mut world);
    world.say(join(passphrase));
    let outcome = world.outcome(2_000);
    assert!(matches!(outcome, Some(Outcome::Joined { .. })), "{outcome:?}");
    world.run(20);
    works(&mut world);
    world
}

/// Data goes both ways, and the station broke no rule.
pub fn works(world: &mut World) {
    world.points.iter_mut().for_each(|point| point.delivered.clear());
    world.radio.delivered.clear();
    world.radio.send(0x0800, b"from the station");
    for point in &mut world.points {
        if point.in_use() {
            point.send_data(0x0800, b"to the station", false);
            point.send_data(0x0806, b"to everybody", true);
        }
    }
    world.run(20);
    let delivered: Vec<_> = world.points.iter().flat_map(|point| &point.delivered).collect();
    assert_eq!(delivered, [b"from the station"]);
    let want = [(0x0800, b"to the station".to_vec()), (0x0806, b"to everybody".to_vec())];
    assert_eq!(world.radio.delivered, want);
    clean(world);
}

pub fn clean(world: &World) {
    assert_eq!(world.radio.broken, [""; 0]);
}
