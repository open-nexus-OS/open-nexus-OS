// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the host model of the MAC (architect 5.1): a register file behind `Bus` and a
//! clause-22 PHY on its MDIO lines — a transaction stays busy for `latency` reads of the control
//! word, negotiation completes after `negotiate_reads` status reads, a "gone" PHY reads all
//! ones. The DMA engine (`dma`) and the non-coherent cache (`cache`) have their own files;
//! [`Machine`] holds both and moves them ahead of every memory access of the driver and the
//! stack, as its seed says ([`Chaos`]): evictions, the device running on, a preemption between
//! a store and its `clean`. [`Rig`] is the rings under test on that machine with
//! `netring::StackSide` on the other end. `mac` puts the MAC's DMA-facing registers (status,
//! soft reset, run bits, poll demands) and its interrupt line around both for the device suites.
//! The measured PHY id (0x001cc916) is the model's golden, never a condition in the driver.
//! OWNERS: @runtime @drivers

pub mod cache;
pub mod dma;
pub mod mac;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use emacd::regs::{MDIO_CONTROL, MDIO_DATA, MDIO_READ, MDIO_START};
use emacd::rings::{Rings, RingsError, RING_BYTES};
use nexus_abi::{DmaRun, SharedMem};
use nexus_driverkit::netring::{object_bytes, DriverSide, NetGeometry, StackSide, BUF_BYTES};
use nexus_hal::Bus;

use cache::{BufCache, BufMem, Cache, RingCache, RingMem, LINE};
use dma::Dma;

/// The PHY id read on the board (2026-12-14).
pub const BOARD_PHY_ID: u32 = 0x001c_c916;

/// A clause-22 PHY.
pub struct ModelPhy {
    pub addr: u8,
    pub regs: [u16; 32],
    /// Reads of the control word a transaction stays busy for.
    pub latency: u32,
    /// Status reads after the restart before negotiation completes (`u32::MAX`: never).
    pub negotiate_reads: u32,
    /// All ones on every read, writes ignored.
    pub gone: bool,
    /// The cable: with it pulled the link bit reads 0.
    pub cable: bool,
    status_reads: u32,
}

impl ModelPhy {
    /// The board's PHY at `addr`, partner advertising 1000 full and 10/100 both.
    pub fn board(addr: u8) -> Self {
        let mut regs = [0u16; 32];
        regs[2] = (BOARD_PHY_ID >> 16) as u16;
        regs[3] = BOARD_PHY_ID as u16;
        regs[5] = 0x45e1; // partner: 10/100 half+full, pause, selector
        regs[10] = 1 << 11; // partner: 1000 full
        ModelPhy {
            addr,
            regs,
            latency: 2,
            negotiate_reads: 3,
            gone: false,
            cable: true,
            status_reads: 0,
        }
    }

    /// Whether the link is up, and with it the clock the MAC sends on.
    pub fn linked(&self) -> bool {
        let negotiated = self.regs[0] & (1 << 12) != 0 && self.status_reads > self.negotiate_reads;
        !self.gone && self.cable && negotiated
    }

    fn read(&mut self, reg: u8) -> u16 {
        if self.gone {
            return 0xffff;
        }
        if reg == 1 {
            self.status_reads += 1;
            let restarted = self.regs[0] & (1 << 12) != 0;
            let done = restarted && self.status_reads > self.negotiate_reads;
            let mut bmsr = 0x7949; // abilities, extended capability
            if done {
                bmsr |= 1 << 5;
                if self.cable {
                    bmsr |= 1 << 2;
                }
            }
            return bmsr;
        }
        self.regs[usize::from(reg & 0x1f)]
    }

    fn write(&mut self, reg: u8, value: u16) {
        if self.gone {
            return;
        }
        // The control register's restart bit is self-clearing; in every other register bit 9
        // is an ordinary field (in the 1000BASE-T control: full duplex advertised).
        let mut stored = value;
        if reg == 0 && value & (1 << 9) != 0 {
            self.status_reads = 0;
            stored &= !(1 << 9);
        }
        self.regs[usize::from(reg & 0x1f)] = stored;
    }
}

/// The MAC's register file with its PHY.
pub struct Model {
    pub regs: RefCell<HashMap<usize, u32>>,
    pub writes: RefCell<Vec<(usize, u32)>>,
    pub phy: RefCell<ModelPhy>,
    busy_left: RefCell<u32>,
}

impl Model {
    pub fn new(phy: ModelPhy) -> Self {
        Model {
            regs: RefCell::new(HashMap::new()),
            writes: RefCell::new(Vec::new()),
            phy: RefCell::new(phy),
            busy_left: RefCell::new(0),
        }
    }

    pub fn word(&self, addr: usize) -> u32 {
        self.regs.borrow().get(&addr).copied().unwrap_or(0)
    }
}

impl Bus for Model {
    fn read(&self, addr: usize) -> u32 {
        if addr == MDIO_CONTROL {
            let mut left = self.busy_left.borrow_mut();
            if *left > 0 {
                *left -= 1;
                if *left == 0 {
                    let ctrl = self.word(MDIO_CONTROL);
                    self.regs.borrow_mut().insert(MDIO_CONTROL, ctrl & !MDIO_START);
                }
            }
        }
        self.word(addr)
    }

    fn write(&self, addr: usize, value: u32) {
        self.writes.borrow_mut().push((addr, value));
        self.regs.borrow_mut().insert(addr, value);
        if addr == MDIO_CONTROL && value & MDIO_START != 0 {
            let phy_addr = (value & 0x1f) as u8;
            let reg = ((value >> 5) & 0x1f) as u8;
            let mut phy = self.phy.borrow_mut();
            if phy_addr == phy.addr {
                if value & MDIO_READ != 0 {
                    let v = phy.read(reg);
                    self.regs.borrow_mut().insert(MDIO_DATA, u32::from(v));
                } else {
                    let data = (self.word(MDIO_DATA) & 0xffff) as u16;
                    phy.write(reg, data);
                }
            } else {
                // Nobody answers at that address: the bus floats high.
                self.regs.borrow_mut().insert(MDIO_DATA, 0xffff);
            }
            let latency = phy.latency;
            *self.busy_left.borrow_mut() = latency;
            if latency == 0 {
                self.regs.borrow_mut().insert(MDIO_CONTROL, value & !MDIO_START);
            }
        }
    }
}

/// The tests' generator (xorshift64*): a seed is a whole run.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A number below `n` (0 for `n` = 0).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            (self.next() >> 16) % n
        }
    }
}

/// How rough the machine is: each a chance in 65536, per memory access of the CPU.
#[derive(Clone, Copy, Default)]
pub struct Chaos {
    /// A lately dirtied line of the accessed object is written back.
    pub evict: u16,
    /// The device does up to four units of work.
    pub device: u16,
    /// Per `clean`: the driver was preempted between its last store and this instruction —
    /// about half of the range's dirty lines went meanwhile and the device ran on.
    pub preempt: u16,
}

/// The memory of the machine and the device that shares it.
pub struct Machine {
    pub cache: Cache,
    pub dma: Option<Dma>,
    pub chaos: Chaos,
    rng: Rng,
}

impl Machine {
    pub fn new(seed: u64, chaos: Chaos) -> Rc<RefCell<Self>> {
        let rng = Rng(seed | 1);
        Rc::new(RefCell::new(Machine { cache: Cache::default(), dma: None, chaos, rng }))
    }

    /// The device does up to `units` of work (a frame out or a frame in each).
    pub fn device(&mut self, units: u64) {
        let Some(dma) = &mut self.dma else { return };
        for _ in 0..units {
            if !dma.step(&mut self.cache, self.rng.next()) {
                break;
            }
        }
    }

    /// What the rest of the machine did before this access of the CPU to object `id`
    /// (`clean` = the range a `clean` is about to write back).
    pub fn before(&mut self, id: usize, clean: Option<Range<usize>>) {
        let Chaos { evict, device, preempt } = self.chaos;
        if evict == 0 && device == 0 && preempt == 0 {
            return;
        }
        let r = self.rng.next();
        if ((r >> 8) as u16) < evict {
            self.cache.evict(id, r >> 56);
        }
        if ((r >> 24) as u16) < device {
            self.device(1 + (r & 3));
        }
        let Some(range) = clean.filter(|_| ((r >> 40) as u16) < preempt) else { return };
        for line in range.start / LINE..range.end.div_ceil(LINE) {
            if self.rng.next() & 0x100 != 0 {
                self.cache.evict_line(id, line);
            }
        }
        let units = self.rng.below(48);
        self.device(units);
    }
}

/// Packet buffers of the rig's device ring (emacd's geometry).
pub const BUFFERS: u16 = 2048;

/// Where the rig's objects sit on the bus.
#[derive(Clone, Copy)]
pub struct Layout {
    pub seed: u64,
    pub chaos: Chaos,
    pub tx_bus: u64,
    pub rx_bus: u64,
    /// The device ring object: two runs from here on, a hole between them.
    pub buf_bus: u64,
}

impl Layout {
    /// The stock ring bases, the buffers above them.
    pub fn new(seed: u64, chaos: Chaos) -> Self {
        Layout { seed, chaos, tx_bus: 0x5811_0000, rx_bus: 0x5811_4000, buf_bus: 0x6000_0000 }
    }
}

/// The rings under test.
pub type TestRings = Rings<RingMem, RingCache, BufMem, BufCache>;

/// The rings on a machine, the stack on the other end of the device ring.
pub struct Rig {
    pub m: Rc<RefCell<Machine>>,
    pub rings: TestRings,
    pub stack: StackSide<BufMem>,
    /// The device ring object, as the stack's mapping.
    pub mem: BufMem,
    /// The object offset of buffer 0.
    pub buffers_at: usize,
}

impl Rig {
    /// Builds the three objects, fills every packet buffer with old bytes (0xa5, sitting
    /// dirty in the cache), makes the rings and starts the device on their bases.
    pub fn new(layout: Layout) -> Result<Self, RingsError> {
        let m = Machine::new(layout.seed, layout.chaos);
        let rig = Self::on(m, layout)?;
        let dma = Dma::new(rig.rings.tx_base(), rig.rings.rx_base());
        rig.m.borrow_mut().dma = Some(dma);
        Ok(rig)
    }

    /// The three objects and the rings on `m`, whose device was not told of them.
    pub fn on(m: Rc<RefCell<Machine>>, layout: Layout) -> Result<Self, RingsError> {
        let bytes = object_bytes(BUFFERS).expect("a device ring of that size");
        let half = (bytes / 2).next_multiple_of(4096);
        let runs = [
            DmaRun { bus: layout.buf_bus, len: half as u64 },
            DmaRun { bus: layout.buf_bus + half as u64 + 0x10_0000, len: (bytes - half) as u64 },
        ];
        let (mem, frames) = cache::buffer_memory(&m, bytes, &runs);
        let geo = NetGeometry {
            buf_count: BUFFERS,
            head_room: 0,
            tail_room: 0,
            mtu: 1500,
            mac: [2, 0, 0, 0, 0, 1],
        };
        let driver = DriverSide::create(mem.clone(), geo).expect("the device ring");
        let stack = StackSide::attach(mem.clone()).expect("the stack attaches");
        let buffers_at = bytes - usize::from(BUFFERS) * BUF_BYTES;
        for buffer in 0..usize::from(BUFFERS) {
            mem.write(buffers_at + buffer * BUF_BYTES, &[0xa5; BUF_BYTES]);
        }
        let tx = cache::ring_memory(&m, layout.tx_bus, RING_BYTES);
        let rx = cache::ring_memory(&m, layout.rx_bus, RING_BYTES);
        let rings = Rings::new(tx, rx, driver, mem.clone(), &runs, frames)?;
        Ok(Rig { m, rings, stack, mem, buffers_at })
    }
}
