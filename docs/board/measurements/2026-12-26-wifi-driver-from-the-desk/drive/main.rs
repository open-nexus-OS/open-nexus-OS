// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Measurement instrument: the whole driver on the desk, the real chip on the board. Everything the
//! driver hands its transport goes over in one frame; the board's module runs it and answers. Delays
//! and waits happen there; whether the interrupt waits is asked for.
//!
//! The settings, the vault and the entropy service are played here: one known network, its name and
//! passphrase from the environment (`DESK_NAME`, `DESK_PASS`), neither of them ever printed.
use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nexus_abi::SharedMem;
use nexus_driverkit::netring::{object_bytes, StackSide, LINK_UP};
use nexus_driverkit::sdio::client::{BusError, Host};
use nexus_driverkit::sdio::host::{At, Card, Fail};
use nexus_driverkit::sdio::ops::{Kind, Op, Status};
use nexus_driverkit::sdio::{
    model::{self, Model},
    Facts,
};
use nexus_driverkit::shared_ring::HostMem;
use nexus_wire::settingsd::networks::{self, Entry, Which, KEY_JOIN, KEY_NETWORKS};
use nexus_wire::{settingsd as settings, vault};
use nexus_wlan::record::State;
use wifid::driver::{Driver, Process};
use wlan_chip::channel::DATA_BYTES;
use wlan_chip::{DEVICE, VENDOR};
use wlan_driver::asks::{Ask, REQUEST_MAX};
use wlan_driver::port::BUFFERS;

/// The station's address in the known network: made up, administered here.
const ADDRESS: [u8; 6] = [6, 0, 0, 0, 0, 0x21];

mod traffic;

struct Ran {
    kind: u8,
    status: u16,
    value: u32,
    aux: u32,
    data: Vec<u8>,
}
struct Chip {
    wire: TcpStream,
    mem: Option<Arc<HostMem>>,
    t: Instant,
    skew: u64,
    armed: bool,
    fired: bool,
    ops: u64,
    frames: u64,
    irqs: u64,
    ran: std::collections::VecDeque<Ran>,
    next: u32,
    held: u32,
    singles: u32,
    /// Kind, address and length of the last operations.
    last: std::collections::VecDeque<(u8, u32, u32)>,
    /// Until then every packet is said, both ways: its kind and length, nothing of its content.
    trace: Duration,
    /// Packets to this station alone by the rate they came at: (rate, sent again) to how many. One
    /// that comes again was not heard to be answered.
    rates: std::collections::BTreeMap<(u32, bool), u32>,
    /// The driver hears no beacon of the 5 GHz band (`DESK_BAND=2`).
    only_two: bool,
}
/// Why the firmware stopped, and the chip's error registers.
const REASONS: [u32; 8] = [0x0164, 0x016C, 0x01F4, 0x8524, 0x8808, 0x8804, 0x0080, 0x01F8];
impl Chip {
    fn count_rates(&mut self, data: &[u8]) {
        for rx in wlan_chip::wire::received(data).flatten() {
            let packet = rx.packet;
            // Event packets aside, and what goes to all.
            if matches!(rx.kind, wlan_chip::wire::RxKind::Frame) && packet[4] & 1 == 0 {
                let rate = u32::from_le_bytes(*rx.head[4..].first_chunk().unwrap()) >> 16 & 0x1FF;
                *self.rates.entry((rate, packet[1] & 8 != 0)).or_default() += 1;
            }
        }
    }
    /// A beacon that names no channel of the 2.4 GHz band is one of the 5 GHz band: it becomes a
    /// frame nobody knows.
    fn hide_five(&self, data: &mut [u8]) {
        let start = data.as_ptr() as usize;
        let mut hidden = Vec::new();
        for rx in wlan_chip::wire::received(data).flatten() {
            let packet = rx.packet;
            if packet[0] == 0x80 && !matches!(rx.kind, wlan_chip::wire::RxKind::Event) {
                let mut at = 36;
                let mut two = false;
                while at + 2 <= packet.len() - 4 {
                    two |= packet[at] == 3 && packet[at + 2] <= 14;
                    at += 2 + usize::from(packet[at + 1]);
                }
                if !two {
                    hidden.push(packet.as_ptr() as usize - start);
                }
            }
        }
        for at in hidden {
            data[at] = 0x70;
        }
    }
    fn say(&self, raws: &[[u8; 32]], from: &impl Fn(usize, usize) -> Vec<u8>, back: &[u8]) {
        let word = |raw: &[u8; 32], at: usize| u32::from_le_bytes(*raw[at..].first_chunk().unwrap());
        let ms = self.t.elapsed().as_millis();
        let mut at = 16 * raws.len();
        for raw in raws {
            let len = word(raw, 8) as usize;
            if raw[0] == 8 {
                // The chip's channels: 12 = a command, 8 = management, 0 = packets.
                let bytes = from(word(raw, 12) as usize, len.min(80));
                match word(raw, 4) >> 12 & 0xF {
                    12 => println!("[{ms:6} ms] > command {:02x?}", &bytes[24..26]),
                    _ => println!(
                        "[{ms:6} ms] > frame {:02x?} seq={} len={} sealed={}",
                        &bytes[48..50],
                        bytes[12] as u16 | (bytes[13] as u16 & 0xF) << 8,
                        u16::from_le_bytes([bytes[8], bytes[9]]) & 0x3FFF,
                        bytes[33] & 1
                    ),
                }
            }
            if raw[0] == 7 {
                for rx in wlan_chip::wire::received(&back[at..at + len]).flatten() {
                    let (packet, n) = (rx.packet, rx.packet.len());
                    match rx.kind {
                        wlan_chip::wire::RxKind::Frame if packet[0] != 0x80 => println!(
                            "[{ms:6} ms] < frame {:02x?} to_all={} seq={} len={n} head3={:08x}",
                            &packet[..2],
                            packet[4] & 1,
                            packet.get(22..24).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) >> 4),
                            u32::from_le_bytes(*rx.head[12..].first_chunk().unwrap())
                        ),
                        wlan_chip::wire::RxKind::Event => {
                            println!("[{ms:6} ms] < event {:02x?}", &packet[..2]);
                        }
                        _ => {}
                    }
                }
                at += len;
            }
        }
    }
    /// After an end nobody wanted: what went over the bus last, and the chip's own words.
    fn explain(&mut self) {
        let last: Vec<String> =
            self.last.iter().map(|(kind, addr, len)| format!("{kind}:{addr:x}/{len}")).collect();
        println!("last: {}", last.join(" "));
        self.ran.clear();
        for reg in REASONS {
            self.send(&[Op { addr: reg, len: 4, ..Op::new(Kind::Rd) }.encode()], |_, _| vec![]);
            if let Some(ran) = self.ran.pop_front() {
                println!("  {reg:#06x} = {:#x}", ran.value);
            }
        }
    }
    /// Everything the client handed over runs on the board in one frame.
    fn fetch(&mut self) {
        let mem = self.mem.clone().unwrap();
        let (req, data) = (mem.load32(20) as usize, mem.load32(28) as usize);
        let (slots, head) = (mem.load32(req + 12), mem.load32(req + 64));
        let mut raws: Vec<[u8; 32]> = Vec::new();
        while self.next != head && raws.len() < 128 {
            let mut raw = [0; 32];
            mem.read(req + 192 + 32 * (self.next % slots) as usize, &mut raw);
            if raw[0] == 9 {
                if !raws.is_empty() {
                    break;
                }
                self.held = u32::from(raw[12]);
                self.next = self.next.wrapping_add(1 + self.held);
                continue;
            }
            if raw[0] == 10 {
                if !raws.is_empty() {
                    break;
                }
                self.next = self.next.wrapping_add(1);
                continue;
            }
            raws.push(raw);
            self.next = self.next.wrapping_add(1);
        }
        self.send(&raws, |at, len| {
            let mut b = vec![0; len];
            mem.read(data + at, &mut b);
            b
        });
    }
    fn send(&mut self, raws: &[[u8; 32]], from: impl Fn(usize, usize) -> Vec<u8>) {
        let word =
            |raw: &[u8; 32], at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        let mut f = (raws.len() as u32).to_le_bytes().to_vec();
        for raw in raws {
            f.extend(raw);
        }
        let mut back = 16 * raws.len();
        for raw in raws {
            if raw[0] == 8 {
                f.extend(from(word(raw, 12) as usize, word(raw, 8) as usize));
            }
            if raw[0] == 7 {
                back += word(raw, 8) as usize;
            }
        }
        self.wire.write_all(&(f.len() as u32).to_le_bytes()).unwrap();
        self.wire.write_all(&f).unwrap();
        let mut b = vec![0; 4 + back];
        self.wire.read_exact(&mut b).unwrap();
        let b = &b[4..];
        if self.trace > Duration::ZERO && self.t.elapsed() < self.trace {
            self.say(raws, &from, b);
        }
        for raw in raws {
            self.last.push_back((raw[0], word(raw, 4), word(raw, 8)));
        }
        while self.last.len() > 60 {
            self.last.pop_front();
        }
        self.ops += raws.len() as u64;
        self.frames += 1;
        let mut at = 16 * raws.len();
        for (i, raw) in raws.iter().enumerate() {
            let w =
                |o: usize| u32::from_le_bytes(b[16 * i + o..16 * i + o + 4].try_into().unwrap());
            let data = if raw[0] == 7 {
                let d = b[at..at + word(raw, 8) as usize].to_vec();
                at += d.len();
                d
            } else {
                vec![]
            };
            if raw[0] != 6 && w(4) as u16 != 2 {
                self.ran.push_back(Ran {
                    kind: raw[0],
                    status: w(4) as u16,
                    value: w(8),
                    aux: w(12),
                    data,
                });
            }
        }
    }
    fn look(&mut self, single: Op) -> Result<u32, Fail> {
        if self.ran.is_empty() {
            if self.singles > 0 {
                self.singles -= 1;
                self.send(&[single.encode()], |_, _| vec![]);
            } else {
                self.fetch();
            }
        }
        let ran = &self.ran[0];
        if ran.status > 2 {
            return Err(Fail {
                status: if ran.status == 3 { Status::Crc } else { Status::Timeout },
                aux: ran.aux,
            });
        }
        Ok(ran.value)
    }
}
impl Card for Chip {
    fn byte(&mut self, at: At, _: Option<u8>, _: bool) -> Result<u8, Fail> {
        let v = self.look(Op { addr: at.addr, ..Op::new(Kind::Rw8) })?;
        self.ran.pop_front();
        Ok(v as u8)
    }
    fn read(&mut self, at: At, len: u32) -> Result<u32, Fail> {
        let v = self.look(Op { addr: at.addr, len, ..Op::new(Kind::Rd) })?;
        if self.ran[0].kind == 2 || self.ran[0].kind == 5 && self.ran[0].status == 0 {
            self.ran.pop_front();
        }
        Ok(v)
    }
    fn write(&mut self, at: At, len: u32, value: u32) -> Result<(), Fail> {
        self.look(Op { addr: at.addr, len, a: value, ..Op::new(Kind::Wr) })?;
        self.ran.pop_front();
        Ok(())
    }
    fn read_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail> {
        self.look(Op { addr: at.addr, len, ..Op::new(Kind::RdData) })?;
        let mut ran = self.ran.pop_front().unwrap();
        self.count_rates(&ran.data);
        if self.only_two {
            self.hide_five(&mut ran.data);
        }
        self.mem.as_ref().unwrap().write(offset, &ran.data);
        Ok(())
    }
    fn write_data(&mut self, _: At, _: usize, _: u32) -> Result<(), Fail> {
        self.look(Op::new(Kind::Delay))?;
        self.ran.pop_front();
        Ok(())
    }
    fn card_irq(&mut self, on: bool) {
        self.armed = on;
        if !on && self.fired {
            self.fired = false;
            self.singles = self.held;
        }
        if on {
            self.fetch_mark();
        }
    }
    fn now(&self) -> u64 {
        self.t.elapsed().as_nanos() as u64 + self.skew
    }
    fn pause_us(&mut self, _: u32) {}
}
impl Chip {
    /// The interrupt was armed: its `OnIrq` and what it holds are behind us in the ring.
    fn fetch_mark(&mut self) {
        let mem = self.mem.clone().unwrap();
        let req = mem.load32(20) as usize;
        let slots = mem.load32(req + 12);
        if self.next == mem.load32(req + 64) {
            return;
        }
        let mut raw = [0; 32];
        mem.read(req + 192 + 32 * (self.next % slots) as usize, &mut raw);
        if raw[0] == 9 {
            self.held = u32::from(raw[12]);
            self.next = self.next.wrapping_add(1 + self.held);
        }
    }
}
impl model::ModelCard for Chip {
    fn attach(&mut self, mem: Arc<HostMem>) {
        self.mem = Some(mem);
    }
    fn advance_to(&mut self, ns: u64) {
        let now = self.now();
        self.skew += ns.saturating_sub(now);
    }
    fn irq_line(&mut self) -> bool {
        if !self.armed || !self.ran.is_empty() {
            return false;
        }
        let mut raw = [0; 32];
        raw[0] = 11;
        self.send(&[raw], |_, _| vec![]);
        let up = self.ran.pop_front().is_some_and(|r| r.status == 0 && r.value & 2 != 0);
        self.irqs += u64::from(up);
        self.fired = up;
        up
    }
}
struct Around {
    bus: Rc<RefCell<Model<Chip>>>,
    t: Instant,
}
impl Host for Around {
    fn notify(&mut self) {
        self.bus.borrow_mut().notify();
    }
    fn sleep(&mut self) -> Result<(), BusError> {
        self.bus.borrow_mut().sleep()
    }
}
impl Process for Around {
    fn now_ns(&self) -> u64 {
        self.t.elapsed().as_nanos() as u64
    }
    fn line(&mut self, line: &str) {
        println!("[{:6} ms] {line}", self.t.elapsed().as_millis());
    }
    fn ready(&mut self, line: &str) {
        self.line(line);
    }
}
/// What the services say to one question of the desk's.
fn answer(ask: Ask, number: u32, name: &str, passphrase: &str) -> Vec<u8> {
    let mut out = vec![0; 2048];
    let len = match ask {
        Ask::Networks => {
            let which = Which { security: 2, name: name.as_bytes() };
            let known = Entry { id: 3, which, auto: true, kept: true, address: ADDRESS, item: 7 };
            let known = (!name.is_empty()).then_some(known);
            networks::encode_list(settings::STATUS_OK, known.into_iter(), &mut out)
        }
        Ask::Key(_) => {
            let key = nexus_wlan::secret::derive(passphrase.as_bytes(), name.as_bytes()).unwrap();
            let mut value = [0; 64];
            let kind = vault::KIND_NETWORK_KEY;
            let n = vault::encode_use_value(kind, key.expose(), &mut value).unwrap();
            vault::encode_rsp(vault::OP_ITEM_USE, vault::STATUS_OK, &value[..n], &mut out)
        }
        Ask::Seed => {
            let mut request = [0; REQUEST_MAX];
            ask.encode(number, &mut request);
            out[..5].copy_from_slice(b"RG\x01\x81\x00");
            out[5..9].copy_from_slice(&request[4..8]);
            std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut out[9..41]).unwrap();
            Some(41)
        }
    };
    out.truncate(len.unwrap());
    out
}

fn main() {
    let seconds: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(20);
    let name = std::env::var("DESK_NAME").unwrap_or_default();
    let passphrase = std::env::var("DESK_PASS").unwrap_or_else(|_| "seven tall ships".into());
    let wire = TcpStream::connect("127.0.0.1:5599").unwrap();
    wire.set_nodelay(true).unwrap();
    let t = Instant::now();
    let facts = Facts {
        func: 1,
        block_bytes: 512,
        max_xfer: 65536,
        vendor: VENDOR,
        device: DEVICE,
        epoch: 1,
    };
    let chip = Chip {
        wire,
        mem: None,
        t,
        skew: 0,
        armed: false,
        fired: false,
        ops: 0,
        frames: 0,
        irqs: 0,
        ran: Default::default(),
        next: 0,
        held: 0,
        singles: 0,
        last: Default::default(),
        trace: Duration::ZERO,
        rates: Default::default(),
        only_two: std::env::var("DESK_BAND").is_ok_and(|band| band == "2"),
    };
    let (client, host) = model::open(chip, facts, DATA_BYTES).unwrap();
    let bus = Rc::new(RefCell::new(host));
    let ring = Arc::new(HostMem::new(object_bytes(BUFFERS).unwrap()));
    let around = Around { bus: bus.clone(), t };
    let mut driver = match Driver::start(client, around, ring.clone(), 0) {
        Ok(driver) => driver,
        Err(why) => {
            println!("START FAILED {why:?} after {} ops", bus.borrow().card.ops);
            return bus.borrow_mut().card.explain();
        }
    };
    println!("wanted: len={}", name.len());
    let mut stack = StackSide::attach(ring).unwrap();
    stack.rx_fill(32).unwrap();
    let now = || t.elapsed().as_nanos() as u64;
    driver.desk().setting(KEY_JOIN, "auto", false, now());
    driver.desk().setting(KEY_NETWORKS, "1", false, now());
    driver.desk().switch(true, now());
    let (mut state, mut link) = (driver.desk().record().state, 0);
    let mut guest: Option<traffic::Guest> = None;
    let mut frame = vec![0; 2048];
    while now() < seconds * 1_000_000_000 {
        let passed = match driver.pass() {
            Ok(passed) => passed,
            Err(why) => {
                println!("STOP {why:?} at {} ms", t.elapsed().as_millis());
                bus.borrow_mut().card.explain();
                break;
            }
        };
        while let Some((ask, number)) = driver.desk().next_ask() {
            let said = answer(ask, number, &name, &passphrase);
            driver.desk().answer(&said, now());
        }
        for line in driver.desk().take_lines() {
            println!("[{:6} ms] {line}", t.elapsed().as_millis());
        }
        let record = driver.desk().record();
        if (record.state, stack.link()) != (state, link) {
            (state, link) = (record.state, stack.link());
            println!("[{:6} ms] {state:?} {:?} link={link:#x}", t.elapsed().as_millis(), record.error);
            if state == State::Joining {
                bus.borrow_mut().card.trace = t.elapsed() + Duration::from_secs(9);
            }
            for seen in &driver.desk().record().networks {
                let wanted = seen.name.as_bytes() == name.as_bytes();
                let (kind, known, five) = (seen.security, seen.known, seen.five);
                let len = seen.name.as_bytes().len();
                println!("            {kind:?} wanted={wanted} known={known} five={five} len={len}");
            }
        }
        if link & LINK_UP == 0 {
            guest = None;
        } else {
            let guest = guest.get_or_insert_with(|| traffic::Guest::new(ADDRESS, now()));
            while let Some(len) = stack.rx_pop(&mut frame).unwrap() {
                guest.heard(&frame[..len], now());
            }
            while let Some(next) = guest.next(now()) {
                if stack.tx_send(&next).unwrap().is_none() {
                    guest.again();
                    break;
                }
            }
        }
        stack.tx_reap().unwrap();
        stack.rx_fill(32).unwrap();
        let idle = !passed.again && !driver.desk().has_actions() && driver.sleep_arm().unwrap();
        if idle && !bus.borrow_mut().turn().unwrap() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    println!("{:?}", driver.stats());
    let bus = bus.borrow();
    println!("ops={} frames={} irqs={}", bus.card.ops, bus.card.frames, bus.card.irqs);
    let rates = bus.card.rates.iter().map(|((r, again), n)| {
        format!("{r:#x}{}={n}", if *again { " again" } else { "" })
    });
    println!("to this station by rate: {}", rates.collect::<Vec<_>>().join(", "));
}
