// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Measurement instrument: the whole driver on the desk, the real chip on the board. Everything the
//! driver hands its transport goes over in one frame; the board's module runs it and answers. Delays
//! and waits happen there; whether the interrupt waits is asked for.
use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nexus_abi::SharedMem;
use nexus_driverkit::sdio::client::{BusError, Host};
use nexus_driverkit::sdio::host::{At, Card, Fail};
use nexus_driverkit::sdio::ops::{Kind, Op, Status};
use nexus_driverkit::sdio::{
    model::{self, Model},
    Facts,
};
use nexus_driverkit::shared_ring::HostMem;
use wifid::driver::{Driver, Process};
use wlan_chip::channel::DATA_BYTES;
use wlan_chip::{DEVICE, VENDOR};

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
}
impl Chip {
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
        let ran = self.ran.pop_front().unwrap();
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
fn main() {
    let seconds: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(20);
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
    let (client, host) = model::open(
        Chip {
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
        },
        facts,
        DATA_BYTES,
    )
    .unwrap();
    let bus = Rc::new(RefCell::new(host));
    let mut driver = match Driver::start(client, Around { bus: bus.clone(), t }, 0) {
        Ok(driver) => driver,
        Err(why) => return println!("START FAILED {why:?} after {} ops", bus.borrow().card.ops),
    };
    let end = t.elapsed() + Duration::from_secs(seconds);
    while t.elapsed() < end {
        match driver.pass() {
            Ok(false) => {}
            Ok(true) => {
                if !bus.borrow_mut().turn().unwrap() {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            Err(why) => {
                println!("STOP {why:?} at {} ms", t.elapsed().as_millis());
                break;
            }
        }
    }
    println!(
        "{:?} ops={} frames={} irqs={}",
        driver.stats(),
        bus.borrow().card.ops,
        bus.borrow().card.frames,
        bus.borrow().card.irqs
    );
}
