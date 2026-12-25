// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the SDIO host and what is soldered to its bus (TASK-0248 P2; RFC-0106 amendment
//! 2026-12-23), against the board as measured (`docs/board/measurements/2026-12-22-wifi-sdio/`):
//! the chip's supply and its enable line are driven as part of the host's bring-up, a second
//! bring-up is the chip's reset, the other SD hosts drive no line, and what the planner refuses
//! before any bus access. The fixtures are `k1.rs`'s.
//! OWNERS: @runtime

use nexus_fdt::Fdt;
use nexus_hal::Bus;
use nexus_soc::table::k1::{GPIO_CLEAR, GPIO_DIRECTION, GPIO_LEVEL, GPIO_SET};
use nexus_soc::PAD_OWNED;
use nexus_soc::{pad_bits, plan, Bias, Executor, PlanError, ProviderKind, Step};

use super::{board_providers, MockBus, Pauses, GPIO_BANK3, GPIO_BASE, SOC_REJECTS};

const SDIO: &str = "/soc/storage-bus/mmc@d4280800";
const SD: &str = "/soc/storage-bus/mmc@d4280000";
const EMMC: &str = "/soc/storage-bus/mmc@d4281000";
/// Lines 64..=95; the supply is line 3, the enable line 20 of bank 3.
const GPIO_BANK2: usize = GPIO_BASE + 0x008;
const SUPPLY: u32 = 1 << 3;
const ENABLE: u32 = 1 << 20;

/// The end of the host's plan: the chip's pads, then enable asserted (low), supply off, its off
/// time, supply on, the hold, enable released, the chip's start-up time.
#[test]
fn the_chip_is_powered_and_reset_by_the_hosts_bring_up() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(SDIO).unwrap(), &providers).unwrap();
    let pinctrl = providers.get(ProviderKind::Pinctrl).unwrap().base;
    let pad = |offset, func| Step::PadSet {
        addr: pinctrl + offset,
        mask: PAD_OWNED,
        value: pad_bits(func, Bias::PullUp),
    };
    let steps: Vec<Step> = plan.steps().copied().collect();
    let bus_pads: Vec<Step> = (0..6).map(|i| pad(0x040 + 4 * i, 1)).collect();
    let at = steps.iter().position(|s| *s == bus_pads[0]).expect("the bus pads");
    assert_eq!(steps[at..at + 6], bus_pads);
    assert_eq!(
        steps[at + 6..],
        [
            pad(0x110, 0),
            pad(0x220, 0),
            Step::GpioOut { bank: GPIO_BANK3, bit: ENABLE, high: false },
            Step::GpioOut { bank: GPIO_BANK2, bit: SUPPLY, high: false },
            Step::Settle { ms: 10 },
            Step::GpioOut { bank: GPIO_BANK2, bit: SUPPLY, high: true },
            Step::Settle { ms: 10 },
            Step::GpioOut { bank: GPIO_BANK3, bit: ENABLE, high: true },
            Step::Settle { ms: 20 },
        ]
    );
}

/// The pads reproduce the stock words' owned fields (read live 2026-12-23).
#[test]
fn the_pads_are_the_stock_words() {
    assert_eq!(pad_bits(1, Bias::PullUp), 0xd041 & PAD_OWNED, "the bus");
    assert_eq!(pad_bits(0, Bias::PullUp), 0xc440 & PAD_OWNED, "the supply's line");
    assert_eq!(pad_bits(0, Bias::PullUp), 0xd040 & PAD_OWNED, "the enable line");
}

/// Up already, brought up again: the only writes are the two lines', and the supply is off in
/// between — the one thing that resets the chip's bus interface. No clock or reset moves.
#[test]
fn bringing_the_host_up_again_resets_the_chip_and_nothing_else() {
    let (fdt, providers) = board_providers();
    let plan = plan(fdt.node_at_path(SDIO).unwrap(), &providers).unwrap();
    let mut bus = MockBus::cold().with_gpio_bank3();
    bus.gpio_banks.push(GPIO_BANK2);
    let pauses = Pauses::default();
    Executor::with_pause(&bus, &pauses).execute(&plan).unwrap();
    assert_eq!(bus.read(GPIO_BANK2 + GPIO_LEVEL as usize) & SUPPLY, SUPPLY);
    assert_eq!(bus.read(GPIO_BANK2 + GPIO_DIRECTION as usize) & SUPPLY, SUPPLY);
    assert_eq!(bus.read(GPIO_BANK3 + GPIO_LEVEL as usize) & ENABLE, ENABLE);

    let before = bus.writes().len();
    Executor::with_pause(&bus, &pauses).execute(&plan).unwrap();
    assert_eq!(
        bus.writes()[before..],
        [
            (GPIO_BANK3 + GPIO_CLEAR as usize, ENABLE),
            (GPIO_BANK2 + GPIO_CLEAR as usize, SUPPLY),
            (GPIO_BANK2 + GPIO_SET as usize, SUPPLY),
            (GPIO_BANK3 + GPIO_SET as usize, ENABLE),
        ]
    );
    assert_eq!(*pauses.0.borrow(), vec![10, 10, 20, 10, 10, 20]);
}

/// The card slot and the boot disk bind neither property: no line, no pause.
#[test]
fn a_host_without_a_slot_of_its_own_drives_no_line() {
    let (fdt, providers) = board_providers();
    for path in [SD, EMMC] {
        let plan = plan(fdt.node_at_path(path).unwrap(), &providers).unwrap();
        let lines = plan.steps().filter(|s| {
            matches!(s, Step::GpioOut { .. } | Step::Settle { .. } | Step::SettleUs { .. })
        });
        assert_eq!(lines.count(), 0, "{path}");
    }
}

/// A supply this plan cannot drive, a sequence that names nothing, a line off the block and a hold
/// past the bound: refused before any bus access, never taken for a powered chip.
#[test]
fn test_reject_a_slot_the_plan_cannot_power() {
    let (_, providers) = board_providers();
    let fdt = Fdt::new(SOC_REJECTS).unwrap();
    let refused = |path: &str| plan(fdt.node_at_path(path).expect(path), &providers).unwrap_err();
    assert_eq!(refused("/slot-rail"), PlanError::ProviderKindUnknown);
    assert_eq!(refused("/slot-dangling"), PlanError::ProviderKindUnknown);
    assert_eq!(refused("/slot-line"), PlanError::GpioUnknown(32));
    assert_eq!(refused("/slot-hold"), PlanError::SettleTooLong(1001));
}
