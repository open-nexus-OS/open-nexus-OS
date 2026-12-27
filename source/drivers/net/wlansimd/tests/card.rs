// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the simulated radio between the real stack side of the device ring and the desk: from a
//! known network to an address, over the ring alone, under a clock that is not the model's.

use nexus_driverkit::netring::{object_bytes, StackSide, LINK_UP};
use nexus_driverkit::shared_ring::HostMem;
use nexus_wire::settingsd::networks::{self, Entry, Which, KEY_JOIN, KEY_NETWORKS};
use nexus_wire::{settingsd as settings, vault};
use nexus_wlan::record::{Radio, State};
use nexus_wlan_model::net::{ARP, ROUTER};
use wlan_driver::asks::{Ask, Peer, REQUEST_MAX};
use wlan_driver::port::BUFFERS;
use wlansimd::card::Card;
use wlansimd::networks::{HOME, NEWER, OPEN, OTHER, PASSPHRASE};

use std::rc::Rc;

const MS: u64 = 1_000_000;
/// The process starts long after the machine did.
const BOOT: u64 = 40_000 * MS;

struct Machine {
    card: Card<Rc<HostMem>>,
    stack: StackSide<Rc<HostMem>>,
    now: u64,
    wakes: usize,
}

impl Machine {
    fn new() -> Machine {
        let mem = Rc::new(HostMem::new(object_bytes(BUFFERS).unwrap()));
        let card = Card::new(mem.clone(), "wlansimd", BOOT).unwrap();
        let mut stack = StackSide::attach(mem).unwrap();
        stack.rx_fill(32).unwrap();
        Machine { card, stack, now: BOOT, wakes: 0 }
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
                    let which = Which { security: 2, name: HOME.as_bytes() };
                    let address = [6, 0, 0, 0, 0, 0x21];
                    let home = Entry { id: 3, which, auto: true, kept: true, address, item: 7 };
                    networks::encode_list(settings::STATUS_OK, [home].into_iter(), &mut out)
                }
                Ask::Key(item) => {
                    assert_eq!(item, 7);
                    let key = nexus_wlan::secret::derive(PASSPHRASE.as_bytes(), HOME.as_bytes());
                    let mut value = [0; 64];
                    let kind = vault::KIND_NETWORK_KEY;
                    let n = vault::encode_use_value(kind, key.unwrap().expose(), &mut value);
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

    /// The next frame the stack finds in the ring.
    fn frame(&mut self) -> Option<Vec<u8>> {
        let mut out = vec![0; 2048];
        let len = self.stack.rx_pop(&mut out).unwrap()?;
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
