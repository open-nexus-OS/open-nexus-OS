// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the Ethernet MAC, its PHY's reset pulse, the EEPROM's I2C bus and the TRNG against
//! the board as measured (TASK-0138 P2, TASK-0194 P1; RFC-0106 amendment 2026-12-14;
//! `docs/board/measurements/2026-12-14-ethernet-entropy-clock/`): the MAC's glue words reach the
//! stock values from cold, the PHY's reset is a real pulse on every bring-up, the bus and the
//! TRNG come up on their table rows and write nothing on the stock board, and what the planner
//! refuses before any bus access. The fixtures are `k1.rs`'s.
//! OWNERS: @runtime

use nexus_fdt::Fdt;
use nexus_hal::Bus;
use nexus_soc::class::Class;
use nexus_soc::table::k1::{GPIO_CLEAR, GPIO_LEVEL, GPIO_SET};
use nexus_soc::PAD_OWNED;
use nexus_soc::{pad_bits, plan, Bias, Executor, PlanError, ProviderKind, Providers, Step};

use super::{board_providers, MockBus, Pauses, APMU_BASE, GPIO_BANK3, SOC_REJECTS};

const EMAC0: &str = "/soc/network-bus/ethernet@cac80000";
const PHY0: &str = "/soc/network-bus/ethernet@cac80000/mdio/ethernet-phy@1";
const I2C2: &str = "/soc/i2c@d4012000";
const I2C8: &str = "/soc/i2c@d401d800";
const RNG: &str = "/soc/rng@f0703800";
const APBC_BASE: usize = 0xd401_5000;

/// From cold the MAC's plan ends with the two measured glue words: the clock-reset word at the
/// stock 0xa007 (the table's gates and reset 0x8003 plus bits 2 and 13) and the delay line.
#[test]
fn the_mac_from_cold_reaches_the_stock_glue_words() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(EMAC0).unwrap(), &providers).unwrap();
    let bus = MockBus::cold();
    Executor::new(&bus).execute(&plan).unwrap();
    assert_eq!(bus.read(APMU_BASE + 0x3e4), 0xa007);
    assert_eq!(bus.read(APMU_BASE + 0x3e8), 0x3c01_4901);
}

/// The PHY's plan: its reset pad on the GPIO function, then the pulse — asserted (active low),
/// 10 ms, released, 100 ms — as the binding's four steps, in that order.
#[test]
fn the_phy_reset_pulse_is_four_steps_after_its_pad() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(PHY0).unwrap(), &providers).unwrap();
    let pinctrl = providers.get(ProviderKind::Pinctrl).unwrap().base;
    let steps: Vec<Step> = plan.steps().copied().collect();
    let line = 1 << 14;
    assert_eq!(
        steps,
        vec![
            Step::PadSet {
                addr: pinctrl + 0x1d0,
                mask: PAD_OWNED,
                value: pad_bits(0, Bias::PullDown)
            },
            Step::GpioOut { bank: GPIO_BANK3, bit: line, high: false },
            Step::Settle { ms: 10 },
            Step::GpioOut { bank: GPIO_BANK3, bit: line, high: true },
            Step::Settle { ms: 100 },
        ]
    );
}

/// On the stock board the PHY runs released (bank 3 line 14 an output, high): the bring-up
/// still pulses it — the driver starts from a reset it caused, never from a PHY another
/// system left configured — clear, hold, set, hold, and nothing else.
#[test]
fn the_phy_on_the_stock_board_is_reset_by_a_real_pulse() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(PHY0).unwrap(), &providers).unwrap();
    let pinctrl = providers.get(ProviderKind::Pinctrl).unwrap().base;
    let bus = MockBus::stock().with_gpio_bank3();
    bus.seed(GPIO_BANK3 + GPIO_LEVEL as usize, 0x3818_4002);
    bus.seed(GPIO_BANK3 + 0x0c, 0x981a_c003);
    bus.seed(pinctrl + 0x1d0, 0xb040);
    let pauses = Pauses::default();
    let report = Executor::with_pause(&bus, &pauses).execute(&plan).unwrap();
    let line = 1 << 14;
    assert_eq!(
        bus.writes(),
        vec![(GPIO_BANK3 + GPIO_CLEAR as usize, line), (GPIO_BANK3 + GPIO_SET as usize, line)]
    );
    assert_eq!(*pauses.0.borrow(), vec![10, 100]);
    assert_eq!((report.gpios, report.settled_ms), (2, 110));
}

/// The EEPROM's bus from cold: its reset is released already (APBC bit 2 clear), the bus and
/// function gates are written, the two pads set; on the stock words (0x38 = 0x3, the pads at
/// 0xd044) nothing is written.
#[test]
fn the_eeprom_bus_comes_up_on_its_rows_and_is_left_alone_on_the_stock_board() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(I2C2).unwrap(), &providers).unwrap();
    let pinctrl = providers.get(ProviderKind::Pinctrl).unwrap().base;
    let word = APBC_BASE + 0x38;
    let cold = MockBus::cold();
    Executor::new(&cold).execute(&plan).unwrap();
    assert_eq!(cold.read(word), 0x3, "both gates on, the reset released");
    let pad = pad_bits(4, Bias::PullUp);
    assert_eq!((cold.read(pinctrl + 0x154), cold.read(pinctrl + 0x158)), (pad, pad));
    let stock = MockBus::cold();
    stock.seed(word, 0x3);
    stock.seed(pinctrl + 0x154, 0xd044);
    stock.seed(pinctrl + 0x158, 0xd044);
    Executor::new(&stock).execute(&plan).unwrap();
    assert!(stock.writes().is_empty(), "{:x?}", stock.writes());
}

/// A register file in which one word reads as zero whatever was written to it.
struct ReadsZero<'a>(&'a MockBus, usize);

impl Bus for ReadsZero<'_> {
    fn read(&self, addr: usize) -> u32 {
        if addr == self.1 {
            return 0;
        }
        self.0.read(addr)
    }
    fn write(&self, addr: usize, value: u32) {
        self.0.write(addr, value);
    }
}

/// The power chip's bus (TASK-0299 P2): its clock and reset word reads as zero whatever it
/// holds (board 2026-12-17: the read-back of its gates read 0 and the bring-up failed). The
/// table lists the word as write-only, so the bring-up writes it unread — the reset released,
/// then both gates, the stock 0x3 — reads nothing back, and its two gate rows of one mask are
/// one write. A second bring-up writes it again: nothing can be read to skip it.
#[test]
fn the_power_chips_bus_comes_up_on_a_word_that_reads_zero() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(I2C8).unwrap(), &providers).unwrap();
    let word = APBC_BASE + 0x20;
    let flagged = plan.steps().filter(|s| {
        matches!(
            s,
            Step::GateOn { write_only: true, .. } | Step::ReleaseReset { write_only: true, .. }
        )
    });
    assert_eq!(flagged.count(), 3, "the reset and the two gates of the one word");
    let regs = MockBus::cold();
    let bus = ReadsZero(&regs, word);
    for run in 0..2 {
        let before = regs.writes().len();
        let report = Executor::new(&bus).execute(&plan).unwrap();
        let wrote: Vec<u32> =
            regs.writes()[before..].iter().filter(|(a, _)| *a == word).map(|w| w.1).collect();
        assert_eq!(wrote, [0x0, 0x3], "run {run}: released, then gated on");
        assert_eq!((report.resets_released, report.clocks_on), (1, 2));
    }
    assert_eq!(regs.read(word), 0x3, "what the hardware holds: the stock word");
}

/// The exception is the table's list and nothing wider: the EEPROM's bus word is not on it,
/// so a write to it that does not read back is the fault it always was — and no other step
/// of the power chip's bus lost its read-back (a pad that reads zero faults).
#[test]
fn test_reject_a_write_that_does_not_read_back_on_a_register_not_listed_write_only() {
    let (fdt, providers) = board_providers();
    assert!(nexus_soc::table::write_only(ProviderKind::Apbc, 0x20));
    assert!(!nexus_soc::table::write_only(ProviderKind::Apbc, 0x38));
    assert!(!nexus_soc::table::write_only(ProviderKind::Apmu, 0x20), "the provider counts");
    let word = APBC_BASE + 0x38;
    let regs = MockBus::cold();
    let i2c2 = plan(fdt.node_at_path(I2C2).unwrap(), &providers).unwrap();
    let fault = Executor::new(&ReadsZero(&regs, word)).execute(&i2c2).unwrap_err();
    assert_eq!(fault, nexus_soc::Fault::ReadBack { addr: word, value: 0 });
    let pad = providers.get(ProviderKind::Pinctrl).unwrap().base + 0x1d4;
    let regs = MockBus::cold();
    let i2c8 = plan(fdt.node_at_path(I2C8).unwrap(), &providers).unwrap();
    let fault = Executor::new(&ReadsZero(&regs, pad)).execute(&i2c8).unwrap_err();
    assert_eq!(fault, nexus_soc::Fault::ReadBack { addr: pad, value: 0 });
}

/// The TRNG on the crypto block's word: from cold its reset released (bit 4 SET) and its gate
/// on (bit 5); the stock word 0x70 (mux 1, gated on, released) takes no write.
#[test]
fn the_trng_comes_up_on_the_crypto_word_and_the_stock_word_takes_no_write() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(RNG).unwrap(), &providers).unwrap();
    let word = APMU_BASE + 0x068;
    let cold = MockBus::cold();
    Executor::new(&cold).execute(&plan).unwrap();
    assert_eq!(cold.read(word), 0x30);
    let stock = MockBus::stock();
    assert_eq!(stock.read(word), 0x70, "the 2026-09-22 capture");
    Executor::new(&stock).execute(&plan).unwrap();
    assert!(stock.writes().is_empty(), "{:x?}", stock.writes());
}

/// The new nodes carry their classes: a requester without `soc.glue.net`, `.rng` or `.i2c`
/// is refused their bring-up by socd before the first bus access.
#[test]
fn the_new_nodes_have_their_classes() {
    let (fdt, _) = board_providers();
    let class = |path: &str| nexus_soc::class::of(fdt.node_at_path(path).unwrap());
    assert_eq!(class(EMAC0), Some(Class::Net));
    assert_eq!(class(PHY0), Some(Class::Net));
    assert_eq!(class(I2C2), Some(Class::I2c));
    assert_eq!(class(RNG), Some(Class::Rng));
}

/// What the planner refuses of a reset pulse, before any bus access: a hold past the settle
/// bound, a bank the block does not have, two lines where the binding names one.
#[test]
fn test_reject_reset_pulse_beyond_bound_unknown_bank_or_two_lines() {
    let fdt = Fdt::new(SOC_REJECTS).unwrap();
    let providers =
        Providers::from_tree(&fdt, |n| n.reg(0).ok().flatten().map(|r| r.addr as usize));
    let refused = |path: &str| plan(fdt.node_at_path(path).unwrap(), &providers).unwrap_err();
    assert_eq!(refused("/phy-reset-long-hold"), PlanError::SettleTooLong(2000));
    assert_eq!(refused("/phy-reset-bad-bank"), PlanError::GpioUnknown(4));
    assert_eq!(refused("/phy-reset-two-lines"), PlanError::GpioUnknown(u32::MAX));
}
