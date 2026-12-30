// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the simulated radio between the real stack side of the device ring and the desk: from a
//! known network to an address, over the ring alone, under a clock that is not the model's.

use nexus_driverkit::netring::{object_bytes, StackSide, LINK_UP};
use nexus_driverkit::shared_ring::HostMem;
use nexus_wire::settingsd::networks::{self, Entry, Which, KEY_JOIN, KEY_NETWORKS};
use nexus_wire::{settingsd as settings, vault};
use nexus_wlan::record::{security_number, Radio, State};
use nexus_wlan::scan::Security;
use nexus_wlan::secret::{Use, USE_MAX};
use nexus_wlan_model::net::{ARP, IPV4, LOOK, LOOK_NUMBER, ROUTER, ROUTER_MAC, SWITCH};
use wlan_driver::asks::{Ask, Peer, REQUEST_MAX};
use wlan_driver::port::BUFFERS;
use wlansimd::card::Card;
use wlansimd::networks::{HOME, NEWER, NEWER_PASSPHRASE, OPEN, OTHER, PASSPHRASE};

use std::rc::Rc;

const MS: u64 = 1_000_000;
/// The process starts long after the machine did.
const BOOT: u64 = 40_000 * MS;

struct Machine {
    card: Card<Rc<HostMem>>,
    stack: StackSide<Rc<HostMem>>,
    now: u64,
    wakes: usize,
    /// The one network the settings name: its kind of security, its name, and what the vault's
    /// item 7 gives a driver of it.
    known: (u8, &'static str, Vec<u8>),
}

impl Machine {
    fn new() -> Machine {
        let mem = Rc::new(HostMem::new(object_bytes(BUFFERS).unwrap()));
        let card = Card::new(mem.clone(), "wlansimd", BOOT).unwrap();
        let mut stack = StackSide::attach(mem).unwrap();
        stack.rx_fill(32).unwrap();
        // Saved before this version knew WPA3: the key alone.
        let key = nexus_wlan::secret::derive(PASSPHRASE.as_bytes(), HOME.as_bytes()).unwrap();
        let known = (2, HOME, key.expose().to_vec());
        Machine { card, stack, now: BOOT, wakes: 0, known }
    }

    /// The settings name `name` instead, saved as `security` with `passphrase` by this version.
    fn saved(mut self, security: Security, name: &'static str, passphrase: &str) -> Machine {
        let used = Use::derive(passphrase.as_bytes(), name.as_bytes(), security).unwrap();
        let mut bytes = [0; USE_MAX];
        let len = used.write(&mut bytes);
        self.known = (security_number(security), name, bytes[..len].to_vec());
        self
    }

    /// The process's loop: wakes for the card's deadline, `late` milliseconds after it.
    fn run(&mut self, milliseconds: u64, late: u64) {
        let end = self.now + milliseconds * MS;
        loop {
            self.card.pass(self.now).unwrap();
            assert_eq!(self.card.broken(), [""; 0]);
            if self.card.desk().has_actions() || !self.card.sleep_arm().unwrap() {
                continue;
            }
            match self.card.next_deadline() {
                Some(due) if due <= end => self.now = self.now.max(due) + late * MS,
                _ => break,
            }
            self.wakes += 1;
        }
        self.now = self.now.max(end);
        self.card.pass(self.now).unwrap();
        assert!(self.card.sleep_arm().unwrap());
    }

    /// Passes until the driver sleeps. The clock stands still.
    fn settles(&mut self) {
        loop {
            self.card.pass(self.now).unwrap();
            assert_eq!(self.card.broken(), [""; 0]);
            if !self.card.desk().has_actions() && self.card.sleep_arm().unwrap() {
                return;
            }
        }
    }

    /// The stack hands a frame over. The driver wakes if the ring says that it is to be told.
    fn rings(&mut self, frame: &[u8]) {
        if self.stack.tx_send(frame).unwrap() == Some(true) {
            self.settles();
        }
    }

    /// The driver's own next deadline wakes it, `late` milliseconds behind.
    fn wakes_next(&mut self, late: u64) {
        let due = self.card.next_deadline().expect("something is due");
        self.now = self.now.max(due) + late * MS;
        self.settles();
    }

    fn switch(&mut self, on: bool) {
        let now = self.now;
        self.card.desk().switch(on, now);
    }

    /// The settings name one known network, whose key is the vault's item 7.
    fn knows_home(&mut self) {
        let now = self.now;
        self.card.desk().setting(KEY_JOIN, "auto", false, now);
        self.card.desk().setting(KEY_NETWORKS, "1", false, now);
        self.answers();
    }

    /// What the services say to everything the desk asks now.
    fn answers(&mut self) {
        while let Some((ask, number)) = self.card.desk().next_ask() {
            let mut out = vec![0; 2048];
            let len = match ask {
                Ask::Networks => {
                    let which = Which { security: self.known.0, name: self.known.1.as_bytes() };
                    let address = [6, 0, 0, 0, 0, 0x21];
                    let home = Entry { id: 3, which, auto: true, kept: true, address, item: 7 };
                    networks::encode_list(settings::STATUS_OK, [home].into_iter(), &mut out)
                }
                Ask::Key(item) => {
                    assert_eq!(item, 7);
                    let mut value = [0; vault::USE_VALUE_MAX_LEN];
                    let kind = vault::KIND_NETWORK_KEY;
                    let n = vault::encode_use_value(kind, &self.known.2, &mut value);
                    let value = &value[..n.unwrap()];
                    vault::encode_rsp(vault::OP_ITEM_USE, vault::STATUS_OK, value, &mut out)
                }
                Ask::Seed => {
                    let mut request = [0; REQUEST_MAX];
                    assert_eq!(ask.encode(number, &mut request).0, Peer::Entropy);
                    out[..5].copy_from_slice(b"RG\x01\x81\x00");
                    out[5..9].copy_from_slice(&request[4..8]);
                    Some(41)
                }
            };
            let now = self.now;
            self.card.desk().answer(&out[..len.unwrap()], now);
        }
    }

    /// Runs until the record says `state`, the services answering all the while.
    fn reaches(&mut self, state: State) {
        for _ in 0..200 {
            if self.card.desk().record().state == state {
                return;
            }
            self.run(100, 0);
            self.answers();
        }
        let lines = self.card.desk().take_lines();
        panic!("still {:?}: {lines:?}", self.card.desk().record().state);
    }

    /// The next frame the stack finds in the ring; it lends the driver a buffer for it.
    fn frame(&mut self) -> Option<Vec<u8>> {
        let mut out = vec![0; 2048];
        let len = self.stack.rx_pop(&mut out).unwrap()?;
        self.stack.rx_fill(32).unwrap();
        out.truncate(len);
        Some(out)
    }

    fn seen(&mut self) -> Vec<String> {
        let networks = &self.card.desk().record().networks;
        networks.iter().map(|n| String::from_utf8(n.name.as_bytes().to_vec()).unwrap()).collect()
    }
}

#[test]
fn a_radio_that_is_off_never_wakes() {
    let mut machine = Machine::new();
    machine.run(3_600_000, 0);
    assert_eq!((machine.wakes, machine.card.next_deadline()), (0, None));
    assert_eq!(machine.card.desk().record().radio, Radio::Off);
}

#[test]
fn a_known_network_carries_the_stacks_frames() {
    let mut machine = Machine::new();
    machine.knows_home();
    machine.switch(true);
    machine.answers();
    machine.reaches(State::Joined);
    let mut names = machine.seen();
    names.sort();
    assert_eq!(names, [HOME, OPEN, OTHER, NEWER]);
    let link = machine.stack.link();
    assert_eq!(link & LINK_UP, LINK_UP);
    // The network's own address, said while the link was down.
    let own = machine.stack.mac_now().unwrap();
    assert_eq!(own, [6, 0, 0, 0, 0, 0x21]);

    // Who has the router's address?
    let mut asked = [&[0xff; 6][..], &own, &ARP.to_be_bytes(), &[0, 1, 8, 0, 6, 4, 0, 1]].concat();
    asked.extend_from_slice(&own);
    asked.extend_from_slice(&[10, 77, 0, 20, 0, 0, 0, 0, 0, 0]);
    asked.extend_from_slice(&ROUTER);
    assert_eq!(machine.stack.tx_send(&asked).unwrap(), Some(true));
    // Woken late every time: what is due happens in its order all the same.
    machine.run(200, 30);
    let answer = machine.frame().expect("the router answers");
    assert_eq!((&answer[..6], &answer[12..14]), (&own[..], &ARP.to_be_bytes()[..]));
    assert_eq!(answer[28..32], ROUTER);
    assert_eq!((machine.card.stats().tx, machine.card.stats().rx), (1, 1));

    // Off is off: the link falls, the ring gives frames back, the clock stands still.
    machine.switch(false);
    machine.run(10, 0);
    assert_eq!(machine.stack.link(), 0);
    machine.stack.tx_send(&asked).unwrap();
    machine.run(10, 0);
    machine.stack.tx_reap().unwrap();
    assert_eq!((machine.card.stats().unsent, machine.stack.errors()), (1, 1));
    machine.wakes = 0;
    machine.run(600_000, 0);
    assert!(machine.wakes < 3, "{} wakes in ten minutes of silence", machine.wakes);

    // Back on, the same network and another link: the stack asks for its address again.
    machine.switch(true);
    machine.answers();
    machine.reaches(State::Joined);
    assert_ne!(machine.stack.link(), link);
}

/// The router is asked every 10 ms while a scan listens to every other channel: each question is
/// answered, and no answer takes longer than one stop elsewhere and the way.
#[test]
fn a_scan_holds_the_stacks_frames_and_loses_none() {
    let (mut machine, _) = joined(Machine::new());
    let own = machine.stack.mac_now().unwrap();
    let mut asked = [&[0xff; 6][..], &own, &ARP.to_be_bytes(), &[0, 1, 8, 0, 6, 4, 0, 1]].concat();
    asked.extend_from_slice(&own);
    asked.extend_from_slice(&[10, 77, 0, 20, 0, 0, 0, 0, 0, 0]);
    asked.extend_from_slice(&ROUTER);
    machine.card.desk().record_moved();
    let now = machine.now;
    assert!(machine.card.desk().user_scan(now));
    let (mut questions, mut answers) = (0, 0);
    let (mut last, mut longest) = (machine.now, 0);
    for _ in 0..900 {
        // Whether the driver is to be woken for it is not asked here: away, it is not.
        questions += u32::from(machine.stack.tx_send(&asked).unwrap().is_some());
        machine.run(10, 0);
        machine.stack.tx_reap().unwrap();
        while machine.frame().is_some() {
            answers += 1;
            longest = longest.max(machine.now - last);
            last = machine.now;
        }
    }
    let now = machine.now;
    assert!(machine.card.desk().user_scan(now), "the first one is over");
    assert_eq!((questions, answers), (900, 900));
    assert!(longest > 50 * MS && longest <= 200 * MS, "a hole of {longest} ns");
    assert_eq!(machine.card.stats().unsent, 0);
}

/// Joins the one known network and gives the lines the driver said on the way.
fn joined(mut machine: Machine) -> (Machine, Vec<String>) {
    machine.knows_home();
    machine.switch(true);
    machine.answers();
    machine.reaches(State::Joined);
    assert_eq!(machine.stack.link() & LINK_UP, LINK_UP);
    let lines = machine.card.desk().take_lines();
    (machine, lines)
}

#[test]
fn a_wpa3_network_is_joined_and_carries_the_stacks_frames() {
    let (mut machine, lines) = joined(Machine::new().saved(Security::Sae, NEWER, NEWER_PASSPHRASE));
    // The line the lane looks for: the way in, never the network.
    assert!(lines.iter().any(|line| line == "wlansimd: join (sec=sae band=2 dfs=0)"), "{lines:?}");
    let own = machine.stack.mac_now().unwrap();
    let mut asked = [&[0xff; 6][..], &own, &ARP.to_be_bytes(), &[0, 1, 8, 0, 6, 4, 0, 1]].concat();
    asked.extend_from_slice(&own);
    asked.extend_from_slice(&[10, 77, 0, 20, 0, 0, 0, 0, 0, 0]);
    asked.extend_from_slice(&ROUTER);
    assert_eq!(machine.stack.tx_send(&asked).unwrap(), Some(true));
    machine.run(200, 30);
    let answer = machine.frame().expect("the router answers");
    assert_eq!((&answer[..6], answer[28..32] == ROUTER), (&own[..], true));
    let said = lines.join("\n").to_lowercase();
    for secret in [NEWER, NEWER_PASSPHRASE, HOME, PASSPHRASE] {
        assert!(!said.contains(&secret.to_lowercase()), "a line names a network or a passphrase");
    }
}

#[test]
fn the_home_network_is_entered_by_what_the_vault_holds_for_it() {
    // The access point tried first is the one on 5 GHz, which offers WPA3 beside WPA2.
    // Saved before this version knew WPA3: the key alone, so WPA2 there.
    let (_, lines) = joined(Machine::new());
    assert!(lines.iter().any(|line| line == "wlansimd: join (sec=wpa2 band=5 dfs=0)"), "{lines:?}");
    // Saved by this version: the key and the point, so WPA3 where it is offered.
    let (_, lines) = joined(Machine::new().saved(Security::Passphrase, HOME, PASSPHRASE));
    assert!(lines.iter().any(|line| line == "wlansimd: join (sec=sae band=5 dfs=0)"), "{lines:?}");
    assert!(lines.iter().all(|line| !line.contains("sec=wpa2")), "{lines:?}");
}

/// The word over the network itself: the home network falls silent for twenty seconds and returns,
/// and the driver is on it again within four seconds of the return.
/// An echo of the stack to an address behind the access point.
fn echo(own: &[u8], to: &[u8; 4]) -> Vec<u8> {
    let mut echo = [&ROUTER_MAC[..], own, &IPV4.to_be_bytes()].concat();
    echo.extend_from_slice(&[0x45, 0, 0, 28, 0, 0, 0, 0, 64, 1, 0, 0, 10, 77, 0, 20]);
    echo.extend_from_slice(to);
    echo.extend_from_slice(&[8, 0, 0, 0, 0, 1]);
    echo.extend_from_slice(&LOOK_NUMBER.to_be_bytes());
    echo
}

/// What the lane's harness does (`selftest-client`'s `radio_join`): the word, then one echo to the
/// router behind the other until the word is answered. The longest wait is the hole a scan makes.
///
/// The driver runs when its own deadline or the stack's bell wakes it, as its process does, and up
/// to `late` milliseconds after that.
#[test]
fn the_radio_looks_around_on_the_word_and_answers_it_when_it_is_over() {
    for late in [0, 3, 11, 24] {
        let (mut machine, _) = joined(Machine::new());
        let own = machine.stack.mac_now().unwrap();
        machine.rings(&echo(&own, &LOOK));
        let (word, mut longest, mut echoes) = (machine.now, 0, 0);
        let over = loop {
            let sent = machine.now;
            machine.rings(&echo(&own, &ROUTER));
            let answer = loop {
                match machine.frame() {
                    Some(answer) => break answer,
                    None => machine.wakes_next(late),
                }
                assert!(machine.now - sent < 20_000 * MS, "late={late}: an echo has no answer");
            };
            longest = longest.max(machine.now - sent);
            if answer[26..30] == LOOK {
                break machine.now;
            }
            echoes += 1;
            machine.stack.tx_reap().unwrap();
            // The harness's own pause; the driver goes on in it.
            let next = machine.now + 10 * MS;
            while machine.card.next_deadline().is_some_and(|due| due <= next) {
                machine.wakes_next(late);
            }
            machine.now = machine.now.max(next);
        };
        assert!(echoes > 38, "late={late}: {echoes} echoes");
        assert!(longest > 50 * MS && longest <= 250 * MS, "late={late}: {} ms", longest / MS);
        assert!((over - word) / MS < 15_000, "late={late}: {} ms", (over - word) / MS);
        let lines = machine.card.desk().take_lines().join("\n");
        assert_eq!(lines.matches("scan done (n=").count(), 1, "{lines}");
    }
}

#[test]
fn the_home_network_falls_silent_on_the_word_and_is_joined_again_when_it_returns() {
    let (mut machine, _) = joined(Machine::new());
    let own = machine.stack.mac_now().unwrap();
    let echo = echo(&own, &SWITCH);
    assert_eq!(machine.stack.tx_send(&echo).unwrap(), Some(true));
    machine.run(200, 0);
    let answer = machine.frame().expect("the echo comes back");
    assert_eq!((&answer[26..30], answer[34]), (&SWITCH[..], 0), "from where it was sent to");
    let mut said = machine.card.said();
    assert_eq!(said, ["sim ap silent (in_ms=2000 for_ms=20000)"]);
    let (word, mut back, mut down) = (machine.now, None, None);
    while machine.now < word + 40_000 * MS {
        machine.run(50, 0);
        machine.answers();
        said.extend(machine.card.said());
        let up = machine.stack.link() & LINK_UP != 0;
        if !up && down.is_none() {
            down = Some(machine.now);
        }
        if said.contains(&"sim ap back") && back.is_none() {
            back = Some(machine.now);
        }
        if up && back.is_some() {
            break;
        }
        assert!(!up || back.is_none() || down.is_none(), "up while the network is silent");
    }
    let (down, back) = (down.expect("the link fell"), back.expect("it returned"));
    assert!(down - word < 6_000 * MS, "the loss was seen after {} ms", (down - word) / MS);
    // Two seconds and twenty after the word, which came up to 200 ms before `word`.
    assert!((21_800 * MS..22_100 * MS).contains(&(back - word)), "{}", (back - word) / MS);
    assert!(machine.now - back <= 4_000 * MS, "joined {} ms after", (machine.now - back) / MS);
    assert_eq!(said.iter().filter(|line| **line == "sim ap back").count(), 1);
    let lines = machine.card.desk().take_lines().join("\n");
    for word in ["link down (reason=silent)", "look (stops=2)", "look heard (after_ms="] {
        assert_eq!(lines.matches(word).count(), 1, "{word}: {lines}");
    }
}

#[test]
fn test_reject_wrong_password_of_the_wpa3_network() {
    let mut machine = Machine::new().saved(Security::Sae, NEWER, "not the lanterns");
    machine.knows_home();
    machine.switch(true);
    machine.answers();
    machine.reaches(State::Failed);
    assert_eq!(machine.card.desk().record().error, nexus_wlan::record::Failure::WrongKey);
    assert_eq!(machine.stack.link() & LINK_UP, 0);
    let lines = machine.card.desk().take_lines();
    assert!(lines.iter().any(|line| line.ends_with("join failed (reason=wrong-key)")), "{lines:?}");
}
