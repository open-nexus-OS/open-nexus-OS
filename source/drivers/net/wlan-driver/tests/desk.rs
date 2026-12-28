// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a WiFi driver without its chip against everything around it (RFC-0136): settingsd's
//! real records and their list, the vault's and the entropy service's frames, the model's radio
//! and access points. From "save this network" to a lease's worth of traffic, and what must not
//! happen on the way: a key asked for that nobody needs, a second try of a wrong key, a word of a
//! passphrase, a name or an address in a line.

use std::collections::BTreeMap;

use nexus_wire::settingsd::networks::{self, Which, KEY_JOIN, KEY_NETWORKS};
use nexus_wire::{settingsd as settings, vault};
use nexus_wlan::record::{Failure, Radio, Record, State};
use nexus_wlan::regulatory::Country;
use nexus_wlan::station::{Radio as Can, Station};
use nexus_wlan_model::access_point::{AccessPoint, Config, Sae};
use nexus_wlan_model::air::World;
use settingsd::nets::{Item, Networks, No};
use wlan_driver::asks::{Ask, Peer, REQUEST_MAX};
use wlan_driver::desk::Desk;

const NAME: &str = "canary-net";
const PASSPHRASE: &str = "canary passphrase";
const PASS: u8 = 2;
const SAE: u8 = 3;

/// The vault and the entropy service, as settingsd and the driver see them.
#[derive(Default)]
struct Vault {
    /// What a driver is given of each: the key, the point, or the key and then the point.
    items: BTreeMap<u32, Vec<u8>>,
    next: u32,
    byte: u8,
}

impl settingsd::nets::World for Vault {
    fn random(&mut self, out: &mut [u8]) -> bool {
        for byte in out {
            self.byte = self.byte.wrapping_mul(29).wrapping_add(17);
            *byte = self.byte;
        }
        true
    }

    fn put_item(&mut self, _: &[u8], used: &[u8], _: &[u8]) -> Result<Item, No> {
        self.next += 1;
        self.items.insert(self.next, used.to_vec());
        Ok(Item { id: self.next, kept: true })
    }

    fn delete_item(&mut self, id: u32) -> Result<(), No> {
        self.items.remove(&id);
        Ok(())
    }
}

/// A device: the driver on the model's air, and the services it asks.
struct Device {
    world: World<Desk>,
    networks: Networks,
    vault: Vault,
    counter: u32,
    asked: Vec<Ask>,
    lines: Vec<String>,
    /// The services do not answer.
    mute: bool,
    /// These are gone.
    dead: &'static [Peer],
    moves: usize,
}

impl Device {
    fn new(points: Vec<Config>) -> Device {
        let can = Can { window: 64, asks: true, country: Some(Country(*b"DE")), ..Can::default() };
        let desk = Desk::new("testwlan", Station::new(can));
        let points = points.into_iter().map(AccessPoint::new).collect();
        Device {
            world: World::new(desk, points, 0x5eed),
            networks: Networks::default(),
            vault: Vault::default(),
            counter: 0,
            asked: Vec::new(),
            lines: Vec::new(),
            mute: false,
            dead: &[],
            moves: 0,
        }
    }

    fn desk(&mut self) -> &mut Desk {
        &mut self.world.radio.station
    }

    /// The stack took the device, and the settings said what stands.
    fn start(&mut self, on: bool) {
        let now = self.world.now;
        self.desk().switch(on, now);
        self.desk().setting(KEY_JOIN, "auto", false, now);
        self.networks_moved();
    }

    fn networks_moved(&mut self) {
        self.counter += 1;
        let (now, counter) = (self.world.now, self.counter.to_string());
        self.desk().setting(KEY_NETWORKS, &counter, true, now);
        self.settle();
    }

    /// The user saves a network, as settingsd does it: the wish, then the list.
    fn save(&mut self, name: &str, passphrase: &str) {
        self.save_as(PASS, name, passphrase);
    }

    fn save_as(&mut self, security: u8, name: &str, passphrase: &str) {
        let which = Which { security, name: name.as_bytes() };
        let saved = self.networks.save(&which, passphrase.as_bytes(), &mut self.vault).unwrap();
        self.want(&saved.id.to_string());
        self.networks_moved();
    }

    fn want(&mut self, value: &str) {
        let now = self.world.now;
        self.desk().setting(KEY_JOIN, value, true, now);
        self.settle();
    }

    /// What the process around the desk does after every wake.
    fn settle(&mut self) {
        loop {
            let actions = self.desk().take_actions();
            self.world.carry_out(actions);
            let lines = self.desk().take_lines();
            self.lines.extend(lines);
            self.moves += usize::from(self.desk().record_moved());
            let Some((ask, nonce)) = (!self.mute).then(|| self.desk().next_ask()).flatten() else {
                if self.desk().has_actions() {
                    continue;
                }
                return;
            };
            self.asked.push(ask);
            let now = self.world.now;
            if self.dead.contains(&ask.encode(nonce, &mut [0; REQUEST_MAX]).0) {
                self.desk().unanswered(now);
                continue;
            }
            let answer = self.answer(ask, nonce);
            self.desk().answer(b"not the answer", now);
            self.desk().answer(&answer, now);
        }
    }

    fn answer(&mut self, ask: Ask, nonce: u32) -> Vec<u8> {
        let mut request = [0; REQUEST_MAX];
        let (peer, len) = ask.encode(nonce, &mut request);
        let request = &request[..len];
        let mut out = vec![0; 2048];
        let len = match peer {
            Peer::Settings => {
                assert!(matches!(networks::decode_request(request), Some(networks::Request::List)));
                networks::encode_list(settings::STATUS_OK, self.networks.entries(), &mut out)
                    .unwrap()
            }
            Peer::Vault => {
                let item = vault::decode_item_use(request).unwrap();
                match self.vault.items.get(&item) {
                    Some(key) => {
                        // By hand: the vault's own encoder writes no empty part, and a test does.
                        let value = [&[vault::KIND_NETWORK_KEY], key.as_slice()].concat();
                        vault::encode_rsp(vault::OP_ITEM_USE, vault::STATUS_OK, &value, &mut out)
                            .unwrap()
                    }
                    None => vault::encode_rsp(
                        vault::OP_ITEM_USE,
                        vault::STATUS_NOT_FOUND,
                        &[],
                        &mut out,
                    )
                    .unwrap(),
                }
            }
            Peer::Entropy => {
                assert_eq!((&request[..4], request[8]), (&b"RG\x01\x01"[..], 32));
                out[..5].copy_from_slice(b"RG\x01\x81\x00");
                out[5..9].copy_from_slice(&request[4..8]);
                out[9..41].copy_from_slice(&[nonce as u8; 32]);
                41
            }
        };
        out.truncate(len);
        out
    }

    fn record(&mut self) -> Record {
        self.desk().record().clone()
    }

    fn state(&mut self) -> State {
        self.record().state
    }

    /// Lets `milliseconds` pass, with the process awake whenever something happens.
    fn run(&mut self, milliseconds: u64) {
        let end = self.world.now + milliseconds * 1_000_000;
        while self.world.now < end {
            let next = self.world.due().clamp(self.world.now + 1, end);
            self.world.catch_up(next);
            self.settle();
        }
    }

    fn reaches(&mut self, state: State, limit: u64) {
        let end = self.world.now + limit * 1_000_000;
        while self.state() != state {
            assert!(self.world.now < end, "still {:?}: {:?}", self.state(), self.lines);
            self.run(1);
        }
    }

    /// Traffic goes both ways, and the radio saw no broken rule.
    fn works(&mut self) {
        self.run(20);
        self.world.radio.delivered.clear();
        self.world.send(0x0800, b"from the stack");
        for point in self.world.points.iter_mut().filter(|point| point.in_use()) {
            point.send_data(0x0800, b"to the stack", false);
        }
        self.run(20);
        assert_eq!(self.world.radio.delivered, [(0x0800, b"to the stack".to_vec())]);
        assert_eq!(self.world.radio.broken, [""; 0]);
    }

    fn count(&self, asks: impl Fn(&Ask) -> bool) -> usize {
        self.asked.iter().filter(|ask| asks(ask)).count()
    }
}

fn point(last: u8, name: &str, passphrase: &str, channel: u8) -> Config {
    Config::new(last, name, Some(passphrase), channel)
}

#[test]
fn a_network_is_saved_joined_and_joined_again_after_a_restart() {
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 36)]);
    device.start(true);
    device.run(6_000);
    let record = device.record();
    assert_eq!((record.radio, record.networks.len(), record.joined), (Radio::On, 1, None));
    assert!(!record.networks[0].known);

    device.save(NAME, PASSPHRASE);
    device.reaches(State::Joined, 2_000);
    device.works();
    // One list for the start, one for the save; the key and its entropy once.
    assert_eq!(device.count(|ask| *ask == Ask::Networks), 3);
    assert_eq!(device.count(|ask| matches!(ask, Ask::Key(_))), 1);
    assert_eq!(device.count(|ask| *ask == Ask::Seed), 1);
    assert!(device.record().networks[0].joined);

    // The device starts anew: the records and the vault are what is left.
    let mut again = Device::new(vec![point(1, NAME, PASSPHRASE, 36)]);
    again.networks = Networks::from_blob(&device.networks.to_blob()).unwrap();
    again.vault = device.vault;
    again.start(true);
    again.reaches(State::Joined, 8_000);
    again.works();
}

#[test]
fn the_record_moves_when_something_moved_and_only_then() {
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 36)]);
    device.start(true);
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Joined, 8_000);
    device.run(100);
    let moves = device.moves;
    assert!((3..12).contains(&moves), "{moves}");
    device.run(5_000);
    assert_eq!(device.moves, moves, "beacons alone are no news");
}

#[test]
fn the_radio_is_silent_until_the_stack_and_the_settings_said_so() {
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 6)]);
    let now = device.world.now;
    device.desk().switch(true, now);
    device.settle();
    device.run(5_000);
    assert_eq!((device.world.sent.len(), device.record().radio), (0, Radio::Off));
    // Off in the settings: the stack holds the switch down.
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 6)]);
    device.start(false);
    device.run(5_000);
    assert_eq!((device.world.sent.len(), device.record().radio), (0, Radio::Off));

    // On, joined, and off again in the middle of a scan.
    let now = device.world.now;
    device.desk().switch(true, now);
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Joined, 8_000);
    let now = device.world.now;
    assert!(device.desk().user_scan(now));
    assert!(!device.desk().user_scan(now), "one runs");
    device.settle();
    device.run(100);
    let now = device.world.now;
    device.desk().switch(false, now);
    device.settle();
    device.run(10);
    let sent = device.world.sent.len();
    device.run(20_000);
    assert_eq!(device.world.sent.len(), sent, "off is silent");
    let record = device.record();
    assert_eq!((record.radio, record.networks.len()), (Radio::Off, 0));
    assert_eq!(device.world.radio.broken, [""; 0]);
}

#[test]
fn a_wrong_passphrase_is_said_once_and_the_right_one_joins() {
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 36)]);
    device.start(true);
    device.save(NAME, "canary but wrong");
    device.reaches(State::Failed, 14_000);
    assert_eq!(device.record().error, Failure::WrongKey);
    device.run(60_000);
    assert_eq!(device.count(|ask| matches!(ask, Ask::Key(_))), 1, "no second try by itself");
    // The user asks for the same once more: that is worth one.
    device.want("0");
    device.run(20_000);
    assert_eq!(device.count(|ask| matches!(ask, Ask::Key(_))), 2);
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Joined, 14_000);
    device.works();
}

#[test]
fn a_key_that_was_replaced_while_it_was_fetched_is_not_used() {
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 36)]);
    device.start(true);
    device.run(6_000);
    device.mute = true;
    device.save(NAME, "canary but wrong");
    // The list goes through, the key stays out.
    let (ask, nonce) = device.desk().next_ask().unwrap();
    let list = device.answer(ask, nonce);
    let now = device.world.now;
    device.desk().answer(&list, now);
    let (first, nonce) = device.desk().next_ask().unwrap();
    assert!(matches!(first, Ask::Key(_)));
    let late = device.answer(first, nonce);
    assert!(device.desk().next_ask().is_none(), "one question at a time");
    // Meanwhile it is saved with another passphrase: another item.
    device.save(NAME, PASSPHRASE);
    device.desk().answer(&late, now);
    device.mute = false;
    device.settle();
    device.reaches(State::Joined, 8_000);
    assert!(device.count(|ask| *ask == first) == 0 && !device.lines.concat().contains("wrong"));
    device.works();
}

#[test]
fn without_an_answer_the_radio_still_looks_around_and_joins_later() {
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 36)]);
    device.dead = &[Peer::Settings];
    device.start(true);
    device.run(6_000);
    assert_eq!(device.record().networks.len(), 1);
    // The vault is gone while a network is wanted: said, and tried again after the next scan.
    device.dead = &[Peer::Vault];
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Failed, 20_000);
    assert_eq!(device.record().error, Failure::Refused);
    device.dead = &[Peer::Entropy];
    let asked = device.count(|ask| *ask == Ask::Seed);
    device.run(60_000);
    assert!(device.count(|ask| *ask == Ask::Seed) > asked && device.state() != State::Joined);
    device.dead = &[];
    device.reaches(State::Joined, 120_000);
    device.works();
}

#[test]
fn a_forgotten_network_is_left_and_not_asked_for() {
    let mut device = Device::new(vec![point(1, NAME, PASSPHRASE, 36)]);
    device.start(true);
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Joined, 8_000);
    let which = Which { security: PASS, name: NAME.as_bytes() };
    device.networks.forget(&which, &mut device.vault).unwrap();
    device.want("auto");
    device.networks_moved();
    device.run(30_000);
    let record = device.record();
    assert_eq!((record.joined, record.networks[0].known), (None, false));
    assert_eq!(device.world.points[0].counts.goodbyes, 1);
    assert_eq!(device.count(|ask| matches!(ask, Ask::Key(_))), 1);
}

#[test]
fn a_wpa3_network_is_joined_and_the_line_says_how_each_one_was_entered() {
    // (the access point, the kind the network is saved as, what the line says)
    let ways = [
        (Config::wpa3(1, NAME, PASSPHRASE, 36), SAE, "join (sec=sae band=5 dfs=0)"),
        // Saved with WPA2, entered with WPA3 where the access point offers it.
        (Config::mixed(1, NAME, PASSPHRASE, 36), PASS, "join (sec=sae band=5 dfs=0)"),
        (Config::mixed(1, NAME, PASSPHRASE, 36), SAE, "join (sec=sae band=5 dfs=0)"),
        (point(1, NAME, PASSPHRASE, 36), PASS, "join (sec=wpa2 band=5 dfs=0)"),
    ];
    for (config, security, line) in ways {
        let mut device = Device::new(vec![config]);
        device.start(true);
        device.save_as(security, NAME, PASSPHRASE);
        device.reaches(State::Joined, 8_000);
        device.works();
        assert!(device.lines.iter().any(|said| said.ends_with(line)), "{line}: {:?}", device.lines);
        let exchanged = u32::from(line.contains("sae"));
        let counts = &device.world.points[0].counts;
        assert_eq!((counts.exchanges, counts.handshakes), (exchanged, 1), "{line}");
        assert_eq!(device.count(|ask| matches!(ask, Ask::Key(_))), 1);
        assert_eq!(device.count(|ask| *ask == Ask::Seed), 1);
    }
}

#[test]
fn a_wrong_password_of_a_wpa3_network_is_said_once() {
    let mut device = Device::new(vec![Config::wpa3(1, NAME, PASSPHRASE, 36)]);
    device.start(true);
    device.save_as(SAE, NAME, "canary but wrong");
    device.reaches(State::Failed, 14_000);
    assert_eq!(device.record().error, Failure::WrongKey);
    device.run(60_000);
    assert_eq!(device.count(|ask| matches!(ask, Ask::Key(_))), 1, "no second try by itself");
    assert_eq!(device.world.points[0].counts.associations, 0);
    device.save_as(SAE, NAME, PASSPHRASE);
    device.reaches(State::Joined, 14_000);
    device.works();
}

#[test]
fn test_reject_wpa2_after_a_failed_sae_on_the_same_access_point() {
    // The vault holds the key and the point; the access point offers both and refuses WPA3's
    // group. The driver does not come back with the key.
    let sae = Sae { refuses_group: true, ..Sae::default() };
    let mut device = Device::new(vec![Config { sae, ..Config::mixed(1, NAME, PASSPHRASE, 36) }]);
    device.start(true);
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Failed, 14_000);
    assert_eq!(device.record().error, Failure::Unsupported);
    device.run(60_000);
    let counts = &device.world.points[0].counts;
    assert_eq!((counts.associations, counts.handshakes, counts.exchanges), (0, 0, 0));
    assert!(device.lines.iter().all(|line| !line.contains("sec=wpa2")), "{:?}", device.lines);
    assert_eq!(device.world.radio.broken, [""; 0]);
}

#[test]
fn test_reject_use_part_of_an_unknown_length() {
    let good = |device: &Device| device.vault.items[&1].clone();
    // Cut, grown, empty; and a point moved off the curve, alone and behind a good key.
    let spoil: [fn(Vec<u8>) -> Vec<u8>; 6] = [
        |used| used[..95].to_vec(),
        |used| used[..33].to_vec(),
        |used| [used, vec![0]].concat(),
        |_| Vec::new(),
        |mut used| {
            used[95] ^= 1;
            used
        },
        |mut used| {
            used[40] ^= 0x80;
            used[32..].to_vec()
        },
    ];
    for (at, spoil) in spoil.into_iter().enumerate() {
        let mut device = Device::new(vec![Config::mixed(1, NAME, PASSPHRASE, 36)]);
        device.start(true);
        device.mute = true;
        device.save(NAME, PASSPHRASE);
        let used = spoil(good(&device));
        device.vault.items.insert(1, used);
        device.mute = false;
        device.settle();
        // No part of it is used: not the key that came whole before a bad point either.
        device.reaches(State::Failed, 20_000);
        assert_eq!(device.record().error, Failure::Refused, "{at}");
        assert_eq!(device.count(|ask| *ask == Ask::Seed), 0, "{at}");
        let counts = &device.world.points[0].counts;
        assert_eq!((counts.associations, counts.exchanges), (0, 0), "{at}");
        assert!(device.world.sent.iter().all(|(_, _, frame)| frame[0] != 0xb0), "{at}");
    }
}

/// An access point silent for 20 s is back: joined again within 4 s of its first beacon.
#[test]
fn an_access_point_silent_for_twenty_seconds_is_joined_again_within_four_of_its_return() {
    let mut device =
        Device::new(vec![point(1, NAME, PASSPHRASE, 36), point(2, "other", "nobody's", 6)]);
    device.start(true);
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Joined, 14_000);
    device.works();
    device.lines.clear();
    let (silent, back) = (device.world.now + 1_000_000_000, device.world.now + 21_000_000_000);
    device.world.points[0].silent(silent, back);
    device.reaches(State::Idle, 6_000);
    let lost = device.world.now;
    // Silent: a look every three seconds, on the one channel it stood on, and nothing joined.
    let (mut looks, mut scans) = (0, 0);
    while device.world.now < back {
        assert_ne!(device.state(), State::Joined, "{:?}", device.lines);
        device.run(10);
        match core::mem::take(&mut device.world.radio.stops).len() {
            0 => {}
            1 => looks += 1,
            _ => scans += 1,
        }
    }
    let seconds = (back - lost) / 1_000_000_000;
    // None while the scan of everything runs, which hears that channel too.
    assert!((seconds / 3 - 3..=seconds / 3).contains(&looks), "{looks} looks in {seconds} s");
    assert!(scans <= 3, "the scan of everything at its own gap: {scans} in {seconds} s");
    // Its first beacon is on the air now.
    assert!(device.world.points[0].is_back() && device.world.now - back < 10_000_000);
    device.reaches(State::Joined, 4_000);
    device.works();
    let said = device.lines.join("\n");
    for word in ["link down (reason=silent)", "look (stops=1)", "look heard (after_ms=", "joined"] {
        assert_eq!(said.matches(word).count(), 1, "{word}: {said}");
    }
    assert!(!said.contains("looks over") && !said.contains("join failed"), "{said}");
}

#[test]
fn test_reject_passphrase_in_log() {
    let mut device = Device::new(vec![
        point(1, NAME, PASSPHRASE, 36),
        point(2, "canary-two", "canary passphrase two", 6),
    ]);
    device.start(true);
    device.save(NAME, "canary but wrong");
    device.reaches(State::Failed, 14_000);
    device.save(NAME, PASSPHRASE);
    device.reaches(State::Joined, 14_000);
    device.save("canary-two", "canary passphrase two");
    device.reaches(State::Joined, 14_000);
    device.world.points[1].throw_out(7);
    device.run(500);
    let said = device.lines.join("\n");
    for word in ["scan done (n=2", "scan heard (band=5", "join (sec=wpa2 band=5", "joined (ms="] {
        assert!(said.contains(word), "{word}: {said}");
    }
    assert!(said.contains("join failed (reason=wrong-key)"), "{said}");
    assert!(said.contains("link down (reason=told code=7)"), "{said}");
    assert!(device.lines.iter().all(|line| line.starts_with("testwlan: ")));
    let record = device.record();
    let debug = format!("{:?} {record:?}", device.asked);
    let addresses = device.networks.entries().map(|entry| entry.address).collect::<Vec<_>>();
    let keys = device.vault.items.values().map(|key| key.to_vec());
    let hex = |bytes: &[u8], gap: &str| {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect::<Vec<_>>().join(gap)
    };
    // In every name and every passphrase here.
    let mut secrets = vec!["canary".to_owned()];
    secrets.extend(addresses.iter().flat_map(|own| [hex(own, ":"), hex(own, "")]));
    // The key and both coordinates of the point.
    secrets.extend(
        keys.flat_map(|used| used.chunks(32).map(|part| hex(&part[..4], "")).collect::<Vec<_>>()),
    );
    for text in [said, debug] {
        let text = text.to_lowercase();
        assert!(secrets.iter().all(|secret| !text.contains(secret.as_str())), "{text}");
    }
}
