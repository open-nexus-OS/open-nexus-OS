// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The radio against the reference: both write to the same made-up registers, and every write has to
//! be the same, in the same order. The reference's writes are kept here as a count and a digest;
//! `oracle` makes them (its README says how).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use wlan_chip::bus::{Io, Sdio};
use wlan_chip::channel::{self, Commands};
use wlan_chip::model::Radio as Model;
use wlan_chip::radio::{Allowance, Radio, Tuned, Width};
use wlan_chip::{scan, station, DEVICE, VENDOR};

use nexus_abi::SharedMem;
use nexus_driverkit::sdio::host::{At, Card, Fail};
use nexus_driverkit::sdio::{model, Facts};
use nexus_driverkit::shared_ring::HostMem;

/// Registers that keep what is written, and the text of every write.
struct Registers {
    radio: Model,
    words: BTreeMap<u32, u32>,
    window: [u8; 12],
    trace: Arc<std::sync::Mutex<String>>,
    mem: Option<Arc<HostMem>>,
    ns: u64,
}

impl Registers {
    fn stored(&self, reg: u32) -> u32 {
        self.words.get(&reg).copied().unwrap_or_else(|| self.radio.unknown(reg))
    }

    fn get(&self, reg: u32) -> u32 {
        let stored = self.stored(reg);
        self.radio.answers(reg, stored).unwrap_or(stored)
    }

    fn set(&mut self, reg: u32, value: u32) {
        writeln!(self.trace.lock().unwrap(), "W {reg:05x} {value:08x}").unwrap();
        self.words.insert(reg, value);
        self.radio.wrote(reg, value);
    }

    /// The window of the bus interface, for what has no address of its own on the bus.
    fn through_window(&mut self) {
        let word = |at: usize| u32::from_le_bytes(self.window[at..at + 4].try_into().unwrap());
        let (reg, data, command) = (word(0) & 0xF_FFFF, word(4), word(8) & 0xFF);
        let shift = 8 * (reg & 3);
        let bits = match command {
            4 => 0xFF,
            5 => 0xFFFF,
            6 => u32::MAX,
            8 => {
                let value = self.get(reg & !3) >> shift;
                return self.window[4..8].copy_from_slice(&value.to_le_bytes());
            }
            other => panic!("the window knows no command {other}"),
        };
        let value = self.stored(reg & !3) & !(bits << shift) | (data & bits) << shift;
        self.set(reg & !3, value);
    }
}

impl Card for Registers {
    fn byte(&mut self, at: At, write: Option<u8>, _back: bool) -> Result<u8, Fail> {
        assert!(at.addr == 0x1043 && write.is_none(), "CMD52 with the power on: {:x}", at.addr);
        Ok(0x80)
    }

    fn read(&mut self, at: At, _len: u32) -> Result<u32, Fail> {
        Ok(match at.addr {
            0x1110 => 640,
            0x1040..0x104C => {
                let at = (at.addr - 0x1040) as usize;
                u32::from_le_bytes(self.window[at..at + 4].try_into().unwrap())
            }
            reg => self.get(reg),
        })
    }

    fn write(&mut self, at: At, _len: u32, value: u32) -> Result<(), Fail> {
        if let 0x1040..0x104C = at.addr {
            let from = (at.addr - 0x1040) as usize;
            self.window[from..from + 4].copy_from_slice(&value.to_le_bytes());
            if at.addr == 0x1048 {
                self.through_window();
            }
        } else {
            self.set(at.addr, value);
        }
        Ok(())
    }

    fn read_data(&mut self, _at: At, _offset: usize, _len: u32) -> Result<(), Fail> {
        panic!("nothing is received here");
    }

    fn write_data(&mut self, _at: At, offset: usize, len: u32) -> Result<(), Fail> {
        let mut bytes = vec![0; len as usize];
        self.mem.as_ref().unwrap().read(offset, &mut bytes);
        let len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize & 0x3FFF;
        let mut command = bytes[24..24 + len].to_vec();
        // Whether an answer is asked for is ours to decide.
        command[5] &= 0x3F;
        let mut trace = self.trace.lock().unwrap();
        trace.push_str("H ");
        command.iter().for_each(|byte| write!(trace, "{byte:02x}").unwrap());
        trace.push('\n');
        Ok(())
    }

    fn card_irq(&mut self, _on: bool) {}

    fn now(&self) -> u64 {
        self.ns
    }

    fn pause_us(&mut self, us: u32) {
        self.ns += u64::from(us) * 1000;
    }
}

impl model::ModelCard for Registers {
    fn attach(&mut self, mem: Arc<HostMem>) {
        self.mem = Some(mem);
    }

    fn advance_to(&mut self, ns: u64) {
        self.ns = self.ns.max(ns);
    }

    fn irq_line(&mut self) -> bool {
        false
    }
}

/// What the reference was started with: the seed, the front end, the country, the channels.
struct Case {
    seed: u64,
    front_end: u8,
    country: &'static [u8; 2],
    channels: [(u8, u8, Width); 2],
}

const fn case(
    seed: u64,
    front_end: u8,
    country: &'static [u8; 2],
    first: (u8, u8, Width),
    second: (u8, u8, Width),
) -> Case {
    Case { seed, front_end, country, channels: [first, second] }
}

const CASES: &[Case] = &[
    case(1, 1, b"00", (6, 6, Width::Mhz20), (38, 36, Width::Mhz40)),
    case(2, 2, b"DE", (1, 1, Width::Mhz20), (106, 100, Width::Mhz80)),
    case(3, 1, b"US", (13, 13, Width::Mhz20), (155, 161, Width::Mhz80)),
    case(4, 3, b"JP", (14, 14, Width::Mhz20), (52, 52, Width::Mhz20)),
    case(5, 5, b"DE", (3, 1, Width::Mhz40), (165, 165, Width::Mhz20)),
    case(6, 4, b"US", (11, 13, Width::Mhz40), (142, 144, Width::Mhz40)),
    case(7, 1, b"DE", (42, 48, Width::Mhz80), (11, 11, Width::Mhz20)),
    case(8, 2, b"00", (100, 100, Width::Mhz20), (58, 60, Width::Mhz80)),
    case(9, 1, b"JP", (36, 36, Width::Mhz20), (40, 40, Width::Mhz20)),
    case(10, 1, b"US", (1, 1, Width::Mhz20), (6, 6, Width::Mhz20)),
    case(11, 6, b"DE", (149, 149, Width::Mhz20), (173, 173, Width::Mhz20)),
    case(12, 7, b"00", (8, 6, Width::Mhz40), (122, 116, Width::Mhz80)),
];

/// How many writes the reference makes in each case, and their digest.
const REFERENCE: [(usize, u64); 12] = [
    (10365, 0x2223_F94F_F748_E7D8),
    (10368, 0x6D4C_F04D_217B_608E),
    (10368, 0x82E8_564D_9A4E_F984),
    (10464, 0xAA55_71BF_83FE_59E4),
    (10619, 0x62CA_4ACF_4B31_AC18),
    (10304, 0xF37A_655A_8AB6_FD22),
    (10690, 0xB2D6_60FB_C05B_B53C),
    (10306, 0x9DEE_31D3_7EB9_EA5F),
    (10510, 0xEFDA_38C2_0093_4CB5),
    (10002, 0xBC99_FC9D_94E2_47CE),
    (10302, 0xB0E0_2F01_7403_6730),
    (10091, 0x9FB3_2790_EE2D_BADF),
];

/// The station's address: nobody's.
const STATION: [u8; 6] = [0x02, 0x12, 0x22, 0x32, 0x42, 0x52];

type Trace = Arc<std::sync::Mutex<String>>;
type Bench = Io<Sdio<Arc<HostMem>, model::Model<Registers>>>;

/// The made-up registers of a case behind the bus, and what is written to them.
fn bench(case: &Case) -> (Bench, Trace) {
    let trace = Arc::new(std::sync::Mutex::new(String::new()));
    let card = Registers {
        radio: Model::new(case.seed, case.front_end),
        words: BTreeMap::new(),
        window: [0; 12],
        trace: trace.clone(),
        mem: None,
        ns: 0,
    };
    let facts = Facts {
        func: 1,
        block_bytes: 512,
        max_xfer: 511 * 512,
        vendor: VENDOR,
        device: DEVICE,
        epoch: 1,
    };
    let (client, host) = model::open(card, facts, channel::DATA_BYTES).unwrap();
    (Io::powered(Sdio { client, host }), trace)
}

/// Everything our radio writes in a case.
fn ours(case: &Case, may_send: bool) -> String {
    let (mut io, trace) = bench(case);
    let mut commands = Commands::default();
    let mut radio = Radio::start(&mut io, &mut commands, 1).unwrap();
    let allowed = Allowance { country: *case.country, highest: i8::MAX };
    station::begin(&mut io, &mut commands, STATION).unwrap();
    for (center, primary, width) in &case.channels {
        let to = Tuned::new(*center, *primary, *width).unwrap();
        radio.tune(&mut io, to, allowed).unwrap();
        radio.calibrate(&mut io, &mut commands, may_send).unwrap();
    }
    let stops = [(1, 120), (36, 110), (149, 255)];
    let stops = stops.map(|(channel, stay_ms)| scan::Stop { channel, stay_ms, home: false });
    scan::begin(&mut io, &mut commands, &stops, None).unwrap();
    scan::end(&mut io, None).unwrap();
    io.flush().unwrap();
    let trace = trace.lock().unwrap().clone();
    trace
}

/// The writes that count, without what we do otherwise on purpose: a read of the analogue part or
/// of the crystal's side, which is a write too, is not repeated for a value nobody uses; the queues
/// are held once around a calibration; a register whose fields the reference sets one by one is
/// written once, and not again with the value it has; the limit of a protected send and the scan's
/// filter belong to other modules; what is said to access points only is not taken; and the chip reports only on frames this station takes, as the
/// stock driver asks for (measured 2026-12-26), where the reference takes a report on every frame.
fn compared(trace: &str) -> Vec<String> {
    const ONE_BY_ONE: [u32; 2] = [0xC400, 0xC404];
    const AGAIN: [u32; 2] = [0x1_0D18, 0x1_0D80];
    const REPORTS: u32 = 0xCE40;
    const TAKEN_ONLY: u32 = 1 << 4;
    let mut out: Vec<String> = Vec::new();
    let mut values = BTreeMap::new();
    let mut last = 0;
    for line in trace.lines() {
        let Some((kind @ ("W" | "H"), rest)) = line.split_once(' ') else { continue };
        if kind == "H" {
            let mut command = rest.to_owned();
            // Its number, and which answers are asked for.
            command.replace_range(6..8, "00");
            let asks = u8::from_str_radix(&command[10..12], 16).unwrap() & 0x3F;
            command.replace_range(10..12, &format!("{asks:02x}"));
            out.push(command);
            last = 0;
            continue;
        }
        let hex = |word: &str| u32::from_str_radix(word, 16).unwrap();
        let (reg, value) = rest.split_once(' ').map(|(reg, value)| (hex(reg), hex(value))).unwrap();
        let value = if reg == REPORTS { value & !TAKEN_ONLY } else { value };
        let same = values.insert(reg, value) == Some(value);
        let skipped = match reg {
            0x1_0378 | 0xC614 | 0xCE20 | 0xCE28 | 0x01F4 | 0x8140..=0x814C | 0x8160 | 0x8164 => {
                true
            }
            0x0270 => value >> 24 & 3 != 0,
            0x1_C000 | 0x1_C020 | 0x1_C100 | 0x1_C120 => value >> 1 & 15 != 15,
            _ => same && AGAIN.contains(&reg),
        };
        if skipped {
            continue;
        }
        if reg == last && ONE_BY_ONE.contains(&reg) {
            out.pop();
        }
        out.push(format!("{reg:05x} {value:08x}"));
        last = reg;
    }
    out
}

fn digest(lines: &[String]) -> u64 {
    let bytes = lines.iter().flat_map(|line| line.bytes().chain(*b"\n"));
    bytes.fold(0xCBF2_9CE4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01B3)
    })
}

/// With `WLAN_ORACLE` = the directory of the reference's traces the writes are compared one by one,
/// and the numbers for [`REFERENCE`] are printed.
#[test]
fn the_radio_writes_what_the_reference_writes() {
    let traces = std::env::var("WLAN_ORACLE").ok();
    for (i, case) in CASES.iter().enumerate() {
        let ours = compared(&ours(case, true));
        if let Some(dir) = &traces {
            let theirs = compared(&std::fs::read_to_string(format!("{dir}/c{i}.txt")).unwrap());
            println!("    ({}, {:#018X}),", theirs.len(), digest(&theirs));
            let differs = theirs.iter().zip(&ours).position(|(theirs, ours)| theirs != ours);
            if let Some(at) = differs {
                let from = at.saturating_sub(3);
                let near = |lines: &[String]| lines[from..lines.len().min(at + 4)].join("\n");
                panic!("case {i}, write {at}: reference\n{}\nours\n{}", near(&theirs), near(&ours));
            }
        }
        if traces.is_none() {
            assert_eq!((ours.len(), digest(&ours)), REFERENCE[i], "case {i}");
        }
    }
}

/// Before a country's rules let this station begin, a calibration measures without sending: the
/// switch of the test packets is never closed.
#[test]
fn a_calibration_that_may_not_send_sends_nothing() {
    let sends = |trace: &str| trace.lines().filter(|line| line.starts_with("W 109c4 ")).count();
    assert!(sends(&ours(&CASES[0], true)) > 0);
    assert_eq!(sends(&ours(&CASES[0], false)), 0);
}

/// The firmware switches the control of the power off when it changes the channel, and the chip
/// sends with the value it started from. Before a scan that comes back that is what the control
/// settled on, by path; the control goes on from there on this channel, and on no other.
#[test]
fn a_scan_that_comes_back_finds_the_power_it_left() {
    const SETTLED: [(u32, u32); 2] = [(0x1_1C60, 0x24), (0x1_3C60, 0xF2)];
    let (mut io, trace) = bench(&CASES[9]);
    let mut commands = Commands::default();
    let mut radio = Radio::start(&mut io, &mut commands, 1).unwrap();
    // The value each path starts from, as the last write says it.
    let starts = |io: &mut Bench| {
        io.flush().unwrap();
        let trace = std::mem::take(&mut *trace.lock().unwrap());
        ["W 15818 ", "W 17818 "].map(|path| {
            let last = trace.lines().filter_map(|line| line.strip_prefix(path)).next_back();
            let value = last.map(|value| u32::from_str_radix(value, 16).unwrap());
            value.map(|value| (value & 0xFF, value >> 28 & 1))
        })
    };
    let mut on = |io: &mut Bench, radio: &mut Radio, channel: u8| {
        let to = Tuned::new(channel, channel, Width::Mhz20).unwrap();
        radio.tune(io, to, Allowance { country: *b"DE", highest: i8::MAX }).unwrap();
        radio.calibrate(io, &mut commands, true).unwrap();
    };
    on(&mut io, &mut radio, 1);
    assert_eq!(starts(&mut io), [Some((0xC0, 1)); 2], "a new channel: from below");

    for (reg, value) in SETTLED {
        io.bus_mut().unwrap().host.card.words.insert(reg, value << 24 | 0x12_3456);
    }
    radio.hold_power(&mut io).unwrap();
    let held = [Some((0x24, 1)), Some((0xF2, 1))];
    assert_eq!(starts(&mut io), held);
    radio.moved();
    on(&mut io, &mut radio, 1);
    assert_eq!(starts(&mut io), held, "back at home it goes on from there");
    on(&mut io, &mut radio, 6);
    assert_eq!(starts(&mut io), [Some((0xC0, 1)); 2]);
}
