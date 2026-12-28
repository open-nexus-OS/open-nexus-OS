// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: control and station together, wired as a driver wires them: from the user's settings
//! to a connection that comes back by itself, and the state the surfaces read.

mod common;

use common::{clean, config, protected, works, world, NAME, PASSPHRASE};
use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::control::{self, Command, Control, Profile, Want};
use nexus_wlan::crypto::Secret;
use nexus_wlan::record::{Failure, Radio, State};
use nexus_wlan::scan::Security;
use nexus_wlan::secret::derive;
use nexus_wlan::station::{Event, Join, Outcome};
use nexus_wlan_model::access_point::Config;
use nexus_wlan_model::air::World;

/// A saved network and the passphrase settingsd keeps for it.
type Saved = (Profile, &'static str);

fn saved(id: u8, name: &str, passphrase: &'static str) -> Saved {
    let name = Name::new(name.as_bytes()).unwrap();
    let address = Addr([2, 0, 0, 0, 0, 0x60 + id]);
    (Profile { id, name, security: Security::Passphrase, auto: true, address, item: 1 }, passphrase)
}

struct Driver {
    world: World,
    control: Control,
    saved: Vec<Saved>,
    asked: Vec<u8>,
}

impl Driver {
    fn new(points: Vec<Config>, saved: Vec<Saved>) -> Driver {
        Driver { world: world(points), control: Control::new(), saved, asked: Vec::new() }
    }

    fn wish(&mut self, radio: bool, want: Want) {
        let profiles: Vec<Profile> = self.saved.iter().map(|(profile, _)| *profile).collect();
        let mut out = Vec::new();
        self.control.wish(radio, &profiles, want, self.world.now, &mut out);
        self.carry_out(out);
    }

    fn carry_out(&mut self, commands: Vec<Command>) {
        for command in commands {
            match command {
                Command::RadioOn => {}
                Command::RadioOff | Command::Leave => self.world.say(Event::Leave),
                Command::Scan => self.world.say(Event::Scan),
                Command::Look => self.world.say(Event::Look),
                Command::AskSecret(id) => {
                    self.asked.push(id);
                    let mut out = Vec::new();
                    self.control.secret(id, true, self.world.now, &mut out);
                    self.carry_out(out);
                }
                Command::Join(profile) => {
                    let (_, passphrase) =
                        self.saved.iter().find(|(saved, _)| saved.id == profile.id).unwrap();
                    let key = derive(passphrase.as_bytes(), profile.name.as_bytes()).unwrap();
                    self.world.say(Event::Join(Join {
                        name: profile.name,
                        security: profile.security,
                        key: Some(key),
                        point: None,
                        address: profile.address,
                        seed: Secret::new([self.asked.len() as u8; 32]),
                    }));
                }
            }
        }
    }

    /// Runs until the state is `state`, at most `limit` milliseconds.
    fn reaches(&mut self, state: State, limit: u64) {
        let end = self.world.now + limit * 1_000_000;
        while self.control.record().state != state {
            assert!(self.world.now < end, "still {:?}", self.control.record().state);
            let deadline = self.control.next_deadline().unwrap_or(u64::MAX).min(end);
            let wait = deadline.saturating_sub(self.world.now).div_ceil(1_000_000);
            self.world.run_until(wait, |world| !world.radio.outcomes.is_empty());
            let now = self.world.now;
            let mut out = Vec::new();
            for outcome in std::mem::take(&mut self.world.radio.outcomes) {
                let outcome = match outcome {
                    Outcome::Scanned => {
                        let networks = self.world.radio.station.table().networks();
                        self.control.scanned(networks, now, &mut out);
                        continue;
                    }
                    Outcome::Joined { band, signal } => control::Outcome::Joined { band, signal },
                    Outcome::Failed(failure) => control::Outcome::Failed(failure),
                    Outcome::Lost(_) => {
                        control::Outcome::Lost { look: self.world.radio.station.watches() }
                    }
                };
                self.control.outcome(outcome, now, &mut out);
            }
            self.control.tick(now, &mut out);
            self.carry_out(out);
        }
    }
}

#[test]
fn it_joins_by_itself_and_comes_back_by_itself() {
    let points = vec![config(1, 36), Config::new(2, "other", Some("not known to us"), 6)];
    let mut driver = Driver::new(points, vec![saved(1, NAME, PASSPHRASE)]);
    driver.wish(true, Want::Auto);
    driver.reaches(State::Joined, 8_000);
    driver.world.run(20);
    works(&mut driver.world);
    let record = driver.control.record().clone();
    assert_eq!((record.radio, record.networks.len()), (Radio::On, 2));
    let joined = &record.networks[usize::from(record.joined.unwrap())];
    assert!(joined.known && joined.joined && joined.five);

    // The access point restarts: ten seconds away, then back.
    driver.world.points[0].off = true;
    driver.world.points[0].forget();
    // Its row still stands in the table, but neither the look nor the scan after the loss hears
    // it: it is not tried, no key is fetched, nothing failed.
    driver.reaches(State::Idle, 12_000);
    assert_eq!(driver.control.record().error, Failure::None);
    assert_eq!(driver.asked.len(), 1);
    driver.world.run(10_000);
    driver.world.points[0].off = false;
    let back = driver.world.now;
    driver.reaches(State::Joined, 30_000);
    assert!(driver.world.now - back < 4_000_000_000, "the next look hears it");
    driver.world.run(20);
    works(&mut driver.world);
    assert_eq!(driver.asked.len(), 2, "the key is asked for each time and kept by nobody");
}

#[test]
fn a_wrong_key_is_tried_once_and_said() {
    let mut driver = Driver::new(vec![config(1, 36)], vec![saved(1, NAME, "not the passphrase")]);
    driver.wish(true, Want::Network(1));
    driver.reaches(State::Failed, 14_000);
    assert_eq!(driver.control.record().error, Failure::WrongKey);
    for _ in 0..3 {
        driver.reaches(State::Scanning, 60_000);
        driver.reaches(State::Failed, 14_000);
    }
    assert_eq!(driver.asked, [1]);
    // The user corrects it: another record, another try.
    driver.saved = vec![saved(2, NAME, PASSPHRASE)];
    driver.wish(true, Want::Network(2));
    driver.reaches(State::Joined, 8_000);
    clean(&driver.world);
}

#[test]
fn the_user_changes_the_network_and_switches_the_radio_off() {
    let second = "second-net";
    let other = Config { signal: -60, ..Config::new(2, second, Some("another secret"), 6) };
    let points = vec![protected(1, 36), other];
    let known = vec![saved(1, NAME, PASSPHRASE), saved(2, second, "another secret")];
    let mut driver = Driver::new(points, known);
    driver.wish(true, Want::Auto);
    driver.reaches(State::Joined, 8_000);
    driver.wish(true, Want::Network(2));
    driver.reaches(State::Joined, 8_000);
    driver.world.run(20);
    assert_eq!(driver.world.points[0].counts.goodbyes, 1);
    assert!(driver.world.points[1].in_use());
    let addresses: Vec<&[u8]> = driver
        .world
        .sent
        .iter()
        .filter(|(_, _, frame)| frame[0] == 0xb0)
        .map(|(_, _, frame)| &frame[10..16])
        .collect();
    assert_eq!(addresses, [[2, 0, 0, 0, 0, 0x61], [2, 0, 0, 0, 0, 0x62]], "one for each network");
    driver.wish(false, Want::Auto);
    driver.world.run(20);
    assert_eq!(driver.control.record().radio, Radio::Off);
    assert_eq!(driver.world.points[1].counts.goodbyes, 1);
    let sent = driver.world.sent.len();
    driver.world.run(60_000);
    assert_eq!(driver.world.sent.len(), sent, "off is silent");
    clean(&driver.world);
}
