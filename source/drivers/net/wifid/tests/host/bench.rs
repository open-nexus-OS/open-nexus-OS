// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The driver over the real rings, between a host service, a chip, a stack and the services it
//! asks: the host's side runs in place whenever the driver sleeps, the air whenever both do, and a
//! scan goes to its next stop when the air is silent too.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use nexus_driverkit::netring::shell::Passed;
use nexus_driverkit::netring::{object_bytes, StackSide};
use nexus_driverkit::sdio::client::{BusError, Host};
use nexus_driverkit::sdio::model::{self, Model};
use nexus_driverkit::sdio::Facts;
use nexus_driverkit::shared_ring::HostMem;
use nexus_wire::settingsd::networks::{self, Entry, Which, KEY_JOIN, KEY_NETWORKS};
use nexus_wire::{settingsd as settings, vault};
use nexus_wlan::cipher::{ccmp_open, ccmp_seal, read_ccmp_header};
use nexus_wlan::crypto::Secret;
use nexus_wlan::frame::{Header, Kind};
use nexus_wlan::record::State;
use nexus_wlan_model::access_point::AccessPoint;
use wifid::driver::{Driver, Process, Stop};
use wlan_chip::channel::DATA_BYTES;
use wlan_chip::model::{Aired, Chip};
use wlan_chip::{DEVICE, VENDOR};
use wlan_driver::asks::{Ask, REQUEST_MAX};
use wlan_driver::port::BUFFERS;

pub const MS: u64 = 1_000_000;
/// The address the settings keep for the one known network, and its key's place in the vault.
pub const ADDRESS: [u8; 6] = [6, 0, 0, 0, 0, 0x21];
const ITEM: u32 = 7;

pub type Bus = Rc<RefCell<Model<Chip>>>;

/// The process around the driver: the host's side, a clock, the lines.
pub struct Around {
    bus: Bus,
    now: Rc<Cell<u64>>,
    lines: Rc<RefCell<Vec<String>>>,
}

impl Host for Around {
    fn notify(&mut self) {
        self.bus.borrow_mut().notify();
    }
    fn sleep(&mut self) -> Result<(), BusError> {
        self.now.set(self.now.get() + 1_000);
        self.bus.borrow_mut().sleep()
    }
}

impl Process for Around {
    fn now_ns(&self) -> u64 {
        self.now.get()
    }
    fn line(&mut self, line: &str) {
        self.lines.borrow_mut().push(line.into());
    }
    fn ready(&mut self, line: &str) {
        self.line(line);
    }
}

/// The network the settings know.
#[derive(Clone)]
pub struct Known {
    pub name: &'static str,
    pub passphrase: &'static str,
}

pub struct Bench {
    pub bus: Bus,
    pub now: Rc<Cell<u64>>,
    pub lines: Rc<RefCell<Vec<String>>>,
    pub driver: Driver<Arc<HostMem>, Around>,
    pub stack: StackSide<Arc<HostMem>>,
    pub known: Option<Known>,
    pub point: Option<AccessPoint>,
    /// Every frame the chip sent, as somebody who listens has it.
    pub sent: Vec<Vec<u8>>,
    /// The words before them.
    pub heads: Vec<Aired>,
}

pub fn facts() -> Facts {
    Facts {
        func: 1,
        block_bytes: 512,
        max_xfer: 511 * 512,
        vendor: VENDOR,
        device: DEVICE,
        epoch: 7,
    }
}

pub fn begin(chip: Chip, facts: Facts) -> Result<Bench, Stop> {
    let (client, host) = model::open(chip, facts, DATA_BYTES).unwrap();
    let bus = Rc::new(RefCell::new(host));
    let (now, lines) = (Rc::new(Cell::new(5 * MS)), Rc::default());
    let around = Around { bus: bus.clone(), now: now.clone(), lines: Rc::clone(&lines) };
    let ring = Arc::new(HostMem::new(object_bytes(BUFFERS).unwrap()));
    let driver = Driver::start(client, around, ring.clone(), 0)?;
    let mut stack = StackSide::attach(ring).unwrap();
    stack.rx_fill(32).unwrap();
    Ok(Bench {
        bus,
        now,
        lines,
        driver,
        stack,
        known: None,
        point: None,
        sent: Vec::new(),
        heads: Vec::new(),
    })
}

pub fn started(change: impl FnOnce(&mut Chip)) -> Bench {
    let mut chip = Chip::default();
    change(&mut chip);
    begin(chip, facts()).unwrap()
}

impl Bench {
    /// One pass of the process's loop; `true` = it sleeps.
    fn pass(&mut self) -> Result<bool, Stop> {
        let Passed { again, .. } = self.driver.pass()?;
        self.answers();
        self.lines.borrow_mut().append(&mut self.driver.desk().take_lines());
        Ok(!again && !self.driver.desk().has_actions() && self.driver.sleep_arm()?)
    }

    /// The driver and the host's side until both have nothing to do. The air stands still, and a
    /// scan stays on the stop it is on.
    pub fn rest(&mut self) -> Result<(), Stop> {
        loop {
            if self.pass()? && !self.bus.borrow_mut().turn().unwrap() {
                return Ok(());
            }
        }
    }

    /// The process's loop until both sides and the air have nothing to do. The clock stands still.
    pub fn settle(&mut self) -> Result<(), Stop> {
        loop {
            self.rest()?;
            // When nobody has anything to say on it, a scan's time on its stop is over.
            if !self.talk() && !self.bus.borrow_mut().card.scan_goes_on() {
                return Ok(());
            }
        }
    }

    /// Time passes: whatever is due happens, at most `milliseconds` from now.
    pub fn run(&mut self, milliseconds: u64) -> Result<(), Stop> {
        let end = self.now.get() + milliseconds * MS;
        self.run_until(end, |_| false)
    }

    fn run_until(&mut self, end: u64, done: impl Fn(&mut Self) -> bool) -> Result<(), Stop> {
        loop {
            self.settle()?;
            let point = self.point.as_ref().map(AccessPoint::next);
            let next = [self.driver.next_deadline(), point].into_iter().flatten().min();
            if done(self) || next.is_none_or(|next| next > end) {
                return Ok(());
            }
            self.now.set(self.now.get().max(next.unwrap()));
        }
    }

    /// Until the record says `state`.
    pub fn reaches(&mut self, state: State) {
        let end = self.now.get() + 60_000 * MS;
        self.run_until(end, |bench| bench.driver.desk().record().state == state).unwrap();
        let got = self.driver.desk().record().state;
        assert_eq!(got, state, "{:#?}", self.lines.borrow());
    }

    pub fn switch(&mut self, on: bool) {
        let now = self.now.get();
        self.driver.desk().switch(on, now);
    }

    /// The settings speak and the stack turns the radio on.
    pub fn turn_on(&mut self) {
        let now = self.now.get();
        self.driver.desk().setting(KEY_JOIN, "auto", false, now);
        self.driver.desk().setting(KEY_NETWORKS, "1", false, now);
        self.switch(true);
    }

    /// What the services say to everything the desk asks now.
    fn answers(&mut self) {
        while let Some((ask, number)) = self.driver.desk().next_ask() {
            let mut out = vec![0; 2048];
            let len = match ask {
                Ask::Networks => {
                    let entries = self.known.iter().map(|known| Entry {
                        id: 3,
                        which: Which { security: 2, name: known.name.as_bytes() },
                        auto: true,
                        kept: true,
                        address: ADDRESS,
                        item: ITEM,
                    });
                    networks::encode_list(settings::STATUS_OK, entries, &mut out)
                }
                Ask::Key(item) => {
                    assert_eq!(item, ITEM);
                    let Known { name, passphrase } = self.known.clone().unwrap();
                    let key = nexus_wlan::secret::derive(passphrase.as_bytes(), name.as_bytes());
                    let mut value = [0; 64];
                    let kind = vault::KIND_NETWORK_KEY;
                    let n = vault::encode_use_value(kind, key.unwrap().expose(), &mut value);
                    let value = &value[..n.unwrap()];
                    vault::encode_rsp(vault::OP_ITEM_USE, vault::STATUS_OK, value, &mut out)
                }
                Ask::Seed => {
                    let mut request = [0; REQUEST_MAX];
                    ask.encode(number, &mut request);
                    out[..5].copy_from_slice(b"RG\x01\x81\x00");
                    out[5..9].copy_from_slice(&request[4..8]);
                    Some(41)
                }
            };
            let now = self.now.get();
            self.driver.desk().answer(&out[..len.unwrap()], now);
        }
    }

    /// The access point hears what the chip sent and the chip what it says; `true` = something was
    /// said. The chip's cipher is here.
    pub fn talk(&mut self) -> bool {
        let now = self.now.get();
        let Some(point) = &mut self.point else { return false };
        let mut bus = self.bus.borrow_mut();
        let card = &mut bus.card;
        let aired = core::mem::take(&mut card.aired);
        let mut said = !aired.is_empty();
        for aired in aired {
            let frame = if aired.sealed().is_some() {
                let key = aired.key.expect("a frame for a key the chip does not have");
                seal(&Secret::new(key), &aired.frame)
            } else {
                aired.frame.clone()
            };
            point.receive(&frame, now);
            self.sent.push(frame);
            self.heads.push(aired);
        }
        point.tick(now);
        let signal = point.config.signal;
        for frame in core::mem::take(&mut point.out) {
            if card.away() {
                // Not on its channel: the scan has beacons of its own.
                continue;
            }
            said = true;
            arrives(card, &frame, signal);
        }
        said
    }

    /// The next frame the stack finds in the ring.
    pub fn frame(&mut self) -> Option<Vec<u8>> {
        let mut out = vec![0; 2048];
        let len = self.stack.rx_pop(&mut out).unwrap()?;
        out.truncate(len);
        Some(out)
    }
}

/// What the chip does with the check of a data frame it is to encipher.
fn seal(key: &Secret<16>, frame: &[u8]) -> Vec<u8> {
    let header = Header::parse(frame).unwrap();
    let (packet, _) = read_ccmp_header(&frame[header.len..]).unwrap();
    let (head, body) = frame.split_at(header.len + 8);
    let mut body = body.to_vec();
    let check = ccmp_seal(key, &head[..header.len], packet, &mut body).unwrap();
    [head, &body, &check].concat()
}

/// A frame of the air at the chip's filter: from its network and for this station, or for all. Data
/// is deciphered with the key its row names; protected management is left to the host.
fn arrives(card: &mut Chip, frame: &[u8], signal: i8) {
    let header = Header::parse(frame).unwrap();
    let (own, network) = card.addresses();
    let all = header.receiver.is_group();
    if header.transmitter.0 != network || !(all || header.receiver.0 == own) {
        return;
    }
    let mut frame = frame.to_vec();
    let mut opened = false;
    if header.protected && header.kind == Kind::Data {
        let (packet, index) = read_ccmp_header(&frame[header.len..]).unwrap();
        if let Some(key) = card.key_for(all, index) {
            let (head, sealed) = frame.split_at_mut(header.len + 8);
            let (text, check) = sealed.split_last_chunk_mut::<8>().unwrap();
            opened = ccmp_open(&Secret::new(key), &head[..header.len], packet, text, check);
        }
    }
    card.arrives(&frame, signal, opened);
}
