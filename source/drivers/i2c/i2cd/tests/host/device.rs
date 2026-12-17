// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Resolution and the order of the checks against the board's tree, and function children
//! (a power chip's RTC) with their register windows against a tree written here.

use i2cd::device::{self, Class};
use nexus_fdt::Fdt;
use nexus_wire::i2c::{Request, STATUS_DENY, STATUS_MALFORMED, STATUS_NOT_FOUND, STATUS_READ_ONLY};

const BOARD: &[u8] = include_bytes!("../../../../../libs/nexus-fdt/tests/goldens/bpi-f3.dtb");
const EEPROM: &str = "/soc/i2c@d4012000/eeprom@50";

fn read(offset: u16, count: u16) -> Request<'static> {
    Request::Read { nonce: 1, path: EEPROM, offset, count }
}

#[test]
fn the_board_eeprom_resolves_read_only_on_bus_2() {
    let fdt = Fdt::new(BOARD).unwrap();
    let d = device::resolve(&fdt, EEPROM).unwrap();
    assert_eq!((d.addr, d.read_only, d.access.class), (0x50, true, Class::Eeprom));
    assert_eq!(d.controller.name(), "i2c@d4012000");
    assert_eq!(
        device::controllers(&fdt).count(),
        2,
        "the EEPROM's bus 2 and the power chip's bus 8"
    );
    let t = device::admit(&d, &read(0, 256), true).unwrap();
    assert_eq!((t.addr, t.offset_len, t.offset[0], t.read, t.count), (0x50, 1, 0, true, 256));
}

/// TASK-0299 P2: the board's power chip on bus 8 is reached only through its RTC function —
/// the path time-syncd derives from the same tree, its chip's address, its own class, writable.
#[test]
fn the_board_power_chip_rtc_resolves_on_bus_8() {
    let fdt = Fdt::new(BOARD).unwrap();
    let d = device::resolve(&fdt, "/soc/i2c@d401d800/pmic@41/rtc").unwrap();
    assert_eq!((d.addr, d.read_only, d.access.class), (0x41, false, Class::Rtc));
    assert_eq!(d.controller.name(), "i2c@d401d800");
    let chip = device::resolve(&fdt, "/soc/i2c@d401d800/pmic@41").err();
    assert_eq!(chip, Some(STATUS_NOT_FOUND), "the chip is never a device by itself");
}

#[test]
fn test_reject_i2c_path_not_a_device() {
    let fdt = Fdt::new(BOARD).unwrap();
    for path in ["/soc/i2c@d4012000", "/soc/i2c@d4012000/eeprom@51", "/soc/rng@f0703800", "/x"] {
        assert_eq!(device::resolve(&fdt, path).err(), Some(STATUS_NOT_FOUND), "{path}");
    }
}

#[test]
fn test_reject_i2c_without_capability() {
    let fdt = Fdt::new(BOARD).unwrap();
    let d = device::resolve(&fdt, EEPROM).unwrap();
    assert_eq!(device::admit(&d, &read(0, 16), false).err(), Some(STATUS_DENY));
    assert_eq!(Class::Eeprom.capability(), b"i2c.eeprom");
}

/// A read-only node refuses every write — even from a caller policy allows.
#[test]
fn test_reject_i2c_write_to_read_only_device() {
    let fdt = Fdt::new(BOARD).unwrap();
    let d = device::resolve(&fdt, EEPROM).unwrap();
    let write = Request::Write { nonce: 1, path: EEPROM, offset: 0, bytes: &[0] };
    assert_eq!(device::admit(&d, &write, true).err(), Some(STATUS_READ_ONLY));
}

#[test]
fn test_reject_i2c_range_beyond_device() {
    let fdt = Fdt::new(BOARD).unwrap();
    let d = device::resolve(&fdt, EEPROM).unwrap();
    assert_eq!(device::admit(&d, &read(250, 7), true).err(), Some(STATUS_MALFORMED));
    assert!(device::admit(&d, &read(250, 6), true).is_ok());
}

// --- Function children (TASK-0299 P2): a power chip's RTC behind the chip's one address. ---

/// A flattened tree written by hand (spec v17): the structure and strings blocks.
#[derive(Default)]
struct Tree {
    structure: Vec<u8>,
    strings: Vec<u8>,
}

impl Tree {
    fn word(&mut self, w: u32) {
        self.structure.extend_from_slice(&w.to_be_bytes());
    }

    fn pad(&mut self) {
        while self.structure.len() % 4 != 0 {
            self.structure.push(0);
        }
    }

    fn begin(&mut self, name: &str) -> &mut Self {
        self.word(1);
        self.structure.extend_from_slice(name.as_bytes());
        self.structure.push(0);
        self.pad();
        self
    }

    fn end(&mut self) -> &mut Self {
        self.word(2);
        self
    }

    fn prop(&mut self, name: &str, value: &[u8]) -> &mut Self {
        let mut key = name.as_bytes().to_vec();
        key.push(0);
        let at = match self.strings.windows(key.len()).position(|w| w == key.as_slice()) {
            Some(at) => at,
            None => {
                self.strings.extend_from_slice(&key);
                self.strings.len() - key.len()
            }
        };
        self.word(3);
        self.word(value.len() as u32);
        self.word(at as u32);
        self.structure.extend_from_slice(value);
        self.pad();
        self
    }

    fn text(&mut self, name: &str, value: &str) -> &mut Self {
        let mut v = value.as_bytes().to_vec();
        v.push(0);
        self.prop(name, &v)
    }

    fn cells(&mut self, name: &str, cells: &[u32]) -> &mut Self {
        let v: Vec<u8> = cells.iter().flat_map(|c| c.to_be_bytes()).collect();
        self.prop(name, &v)
    }

    /// A chip at `addr` with one function child `function` of compatible `fcompat`.
    fn chip(&mut self, addr: u32, chip_on: bool, function: &str, fcompat: &str, fn_on: bool) {
        self.begin(&format!("pmic@{addr:x}"))
            .text("compatible", "spacemit,p1")
            .cells("reg", &[addr]);
        if !chip_on {
            self.text("status", "disabled");
        }
        self.begin(function).text("compatible", fcompat);
        if !fn_on {
            self.text("status", "disabled");
        }
        self.end().end();
    }

    fn controller(&mut self, reg: u32, on: bool) -> &mut Self {
        self.begin(&format!("i2c@{reg:x}")).text("compatible", "spacemit,k1-i2c");
        self.cells("reg", &[0, reg, 0, 0x38])
            .cells("#address-cells", &[1])
            .cells("#size-cells", &[0]);
        if !on {
            self.text("status", "disabled");
        }
        self
    }

    fn finish(mut self) -> Vec<u8> {
        self.word(9);
        let (off_struct, header_and_rsv) = (56u32, 56usize);
        let off_strings = off_struct + self.structure.len() as u32;
        let total = off_strings + self.strings.len() as u32;
        let header = [
            0xd00d_feed,
            total,
            off_struct,
            off_strings,
            40,
            17,
            16,
            0,
            self.strings.len() as u32,
            self.structure.len() as u32,
        ];
        let mut out: Vec<u8> = header.iter().flat_map(|w| w.to_be_bytes()).collect();
        out.resize(header_and_rsv, 0);
        out.extend_from_slice(&self.structure);
        out.extend_from_slice(&self.strings);
        out
    }
}

const RTC: &str = "/soc/i2c@d401d800/pmic@41/rtc";

/// Bus 8 with the power chip and its RTC, the cases around it, and a disabled controller.
fn synthetic() -> Vec<u8> {
    let mut t = Tree::default();
    t.begin("").cells("#address-cells", &[2]).cells("#size-cells", &[2]);
    t.begin("soc").cells("#address-cells", &[2]).cells("#size-cells", &[2]);
    t.controller(0xd401_d800, true);
    t.chip(0x41, true, "rtc", "spacemit,p1-rtc", true);
    t.chip(0x42, false, "rtc", "spacemit,p1-rtc", true);
    t.chip(0x43, true, "rtc", "spacemit,p1-rtc", false);
    t.chip(0x44, true, "adc", "spacemit,p1-adc", true);
    t.chip(0x45, true, "eeprom", "atmel,24c02", true);
    t.begin("rtc@46").text("compatible", "spacemit,p1-rtc").cells("reg", &[0x46]).end();
    t.end();
    t.controller(0xd401_2000, false);
    t.chip(0x41, true, "rtc", "spacemit,p1-rtc", true);
    t.end();
    t.begin("bridge").cells("#address-cells", &[1]).cells("#size-cells", &[0]);
    t.chip(0x41, true, "rtc", "spacemit,p1-rtc", true);
    t.end();
    t.end().end();
    t.finish()
}

fn rtc_read(offset: u16, count: u16) -> Request<'static> {
    Request::Read { nonce: 1, path: RTC, offset, count }
}

fn rtc_write(offset: u16, bytes: &'static [u8]) -> Request<'static> {
    Request::Write { nonce: 1, path: RTC, offset, bytes }
}

#[test]
fn a_function_child_resolves_to_its_chip_and_controller() {
    let tree = synthetic();
    let fdt = Fdt::new(&tree).unwrap();
    let d = device::resolve(&fdt, RTC).unwrap();
    assert_eq!((d.node.name(), d.addr, d.read_only), ("rtc", 0x41, false));
    assert_eq!(d.access.class, Class::Rtc);
    // C3 routes by the controller's reg: the chip's parent, not the chip.
    assert_eq!(d.controller.name(), "i2c@d401d800");
    assert_eq!(d.controller.reg(0).unwrap().map(|r| r.addr), Some(0xd401_d800));
    let t = device::admit(&d, &rtc_read(0x0d, 6), true).unwrap();
    assert_eq!((t.addr, t.offset_len, t.offset[0], t.read, t.count), (0x41, 1, 0x0d, true, 6));
}

/// One window or nothing: before, after, between, straddling, both windows at once, overflow.
#[test]
fn test_reject_i2c_function_outside_window() {
    let tree = synthetic();
    let fdt = Fdt::new(&tree).unwrap();
    let d = device::resolve(&fdt, RTC).unwrap();
    let outside: &[(u16, u16)] = &[
        (0x00, 1),
        (0x0c, 1),
        (0x0c, 2),
        (0x12, 2),
        (0x13, 1),
        (0x14, 1),
        (0x1c, 2),
        (0x1d, 2),
        (0x1e, 1),
        (0x0d, 0x11),
        (0x12, 0x0c),
        (0x0d, 0),
        (0xffff, 2),
        (0xffff, 0xffff),
    ];
    const ZEROS: [u8; 0x11] = [0; 0x11];
    for &(offset, count) in outside {
        let r = device::admit(&d, &rtc_read(offset, count), true);
        assert_eq!(r.err(), Some(STATUS_MALFORMED), "read {offset:#x}+{count}");
        let bytes = &ZEROS[..usize::from(count).min(ZEROS.len())];
        let w = device::admit(&d, &rtc_write(offset, bytes), true);
        assert_eq!(w.err(), Some(STATUS_MALFORMED), "write {offset:#x}+{}", bytes.len());
    }
    for &(offset, count) in &[(0x0d, 6), (0x0d, 1), (0x12, 1), (0x10, 3), (0x1d, 1)] {
        assert!(device::admit(&d, &rtc_read(offset, count), true).is_ok(), "{offset:#x}");
        let bytes = &ZEROS[..usize::from(count)];
        assert!(device::admit(&d, &rtc_write(offset, bytes), true).is_ok(), "{offset:#x}");
    }
}

/// A disabled chip, function or controller, or a chip on no bound controller: not a device.
#[test]
fn test_reject_i2c_function_chip_disabled() {
    let tree = synthetic();
    let fdt = Fdt::new(&tree).unwrap();
    for path in [
        "/soc/i2c@d401d800/pmic@42/rtc",
        "/soc/i2c@d401d800/pmic@43/rtc",
        "/soc/i2c@d4012000/pmic@41/rtc",
        "/soc/bridge/pmic@41/rtc",
    ] {
        assert_eq!(device::resolve(&fdt, path).err(), Some(STATUS_NOT_FOUND), "{path}");
    }
}

/// The chip is reached only through a function with a table entry; tables never cross.
#[test]
fn test_reject_i2c_chip_node_is_not_a_device() {
    let tree = synthetic();
    let fdt = Fdt::new(&tree).unwrap();
    for path in [
        "/soc/i2c@d401d800/pmic@41",
        "/soc/i2c@d401d800/pmic@44/adc",
        "/soc/i2c@d401d800/pmic@45/eeprom",
        "/soc/i2c@d401d800/rtc@46",
        "/soc/i2c@d401d800/pmic@41/rtc/x",
    ] {
        assert_eq!(device::resolve(&fdt, path).err(), Some(STATUS_NOT_FOUND), "{path}");
    }
}

/// The class asked of policyd is the function's: `i2c.rtc`, whatever the chip is.
#[test]
fn test_reject_i2c_rtc_without_capability() {
    let tree = synthetic();
    let fdt = Fdt::new(&tree).unwrap();
    let d = device::resolve(&fdt, RTC).unwrap();
    assert_eq!(d.access.class.capability(), b"i2c.rtc");
    assert_eq!(device::admit(&d, &rtc_read(0x0d, 6), false).err(), Some(STATUS_DENY));
    let w = rtc_write(0x0d, &[0; 6]);
    assert_eq!(device::admit(&d, &w, false).err(), Some(STATUS_DENY));
}

/// Every register time-syncd touches lies inside the function's windows.
#[test]
fn every_pmic_rtc_register_lies_inside_the_rtc_windows() {
    let tree = synthetic();
    let fdt = Fdt::new(&tree).unwrap();
    let d = device::resolve(&fdt, RTC).unwrap();
    let time = u16::from(pmic_rtc::TIME_REG);
    let ctrl = u16::from(pmic_rtc::CTRL_REG);
    let burst = pmic_rtc::TIME_LEN as u16;
    let ranges = [(time, burst), (ctrl, 1)];
    let singles = (time..time + burst).chain([ctrl]).map(|r| (r, 1));
    for (offset, count) in ranges.into_iter().chain(singles) {
        assert!(device::admit(&d, &rtc_read(offset, count), true).is_ok(), "{offset:#x}+{count}");
        let w =
            Request::Write { nonce: 1, path: RTC, offset, bytes: &[0; 6][..usize::from(count)] };
        assert!(device::admit(&d, &w, true).is_ok(), "write {offset:#x}+{count}");
    }
}

/// The RTC's six-byte time burst at `0x0d`, as the bus carries it: address+W, offset, data.
#[test]
fn the_rtc_time_burst_is_these_bus_bytes() {
    use i2cd::controller::{Speed, DBR, SR, SR_W1C};
    use i2cd::engine::{Done, Engine, Job};
    use nexus_hal::Bus;
    use nexus_wire::i2c::STATUS_OK;

    let tree = synthetic();
    let fdt = Fdt::new(&tree).unwrap();
    let d = device::resolve(&fdt, RTC).unwrap();
    const TIME: [u8; 6] = [0x1e, 0x2d, 0x0c, 0x0f, 0x05, 0x1a];
    let transfer = device::admit(&d, &rtc_write(0x0d, &TIME), true).unwrap();

    let m = crate::model::Model::new(0x41);
    let mut e = Engine::new(Speed::Fast);
    let (mut now, mut out) = (0u64, Vec::new());
    let drive = |e: &mut Engine<u32>, now: &mut u64, out: &mut Vec<(u32, u8)>| {
        for _ in 0..10_000 {
            let mut record = |done: Done<'_, u32>| out.push((done.reply, done.status));
            if m.read(SR) & SR_W1C != 0 {
                e.on_irq(&m, *now, &mut record);
                continue;
            }
            match e.next_deadline() {
                Some(at) => {
                    *now = at;
                    e.on_deadline(&m, *now, &mut record);
                }
                None => return,
            }
        }
        panic!("the bus never settled");
    };
    e.begin(&m, now, &mut |_| {});
    drive(&mut e, &mut now, &mut out);
    m.writes.borrow_mut().clear();
    assert!(e.submit(&m, now, Job::new(transfer, &TIME, 1, 1), &mut |_| {}).is_ok());
    drive(&mut e, &mut now, &mut out);

    assert_eq!(out, vec![(1, STATUS_OK)]);
    let on_bus: Vec<u32> = m.writes.borrow().iter().filter(|w| w.0 == DBR).map(|w| w.1).collect();
    assert_eq!(on_bus, vec![0x82, 0x0d, 0x1e, 0x2d, 0x0c, 0x0f, 0x05, 0x1a]);
    assert_eq!(&m.eeprom.borrow()[0x0d..0x13], &TIME);
}
