// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd's RTC choice on synthetic trees and the write's second boundary
//! (TASK-0299 P2).
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: this file

use nexus_fdt::Fdt;
use time_syncd::rtc::{i2c_rtc_path, next_second, readback_ok, WritePlan};

const TREES: &[u8] = include_bytes!("goldens/rtc-trees.dtb");
const NONE: &[u8] = include_bytes!("goldens/rtc-none.dtb");

#[test]
fn the_enabled_function_is_the_rtc() {
    let fdt = Fdt::new(TREES).expect("tree");
    let mut buf = [0u8; 96];
    assert_eq!(i2c_rtc_path(&fdt, &mut buf), Some("/soc/i2c@2000/pmic@41/rtc"));
}

#[test]
fn test_reject_rtc_function_disabled_anywhere_above() {
    // The tree's three other functions sit under a disabled controller, a disabled chip and
    // themselves disabled: the choice above skipped them all (it named @41 on the live bus).
    let fdt = Fdt::new(TREES).expect("tree");
    let mut buf = [0u8; 96];
    let path = i2c_rtc_path(&fdt, &mut buf).expect("one");
    for skipped in ["i2c@1000", "pmic@40", "pmic@42"] {
        assert!(!path.contains(skipped), "{path}");
    }
}

/// The board's tree (the golden the FIT carries): the path i2cd resolves to the power chip's
/// RTC function (`i2cd/tests/host/device.rs` pins the same string).
#[test]
fn the_board_tree_names_the_power_chip_rtc() {
    const BOARD: &[u8] = include_bytes!("../../../libs/nexus-fdt/tests/goldens/bpi-f3.dtb");
    let fdt = Fdt::new(BOARD).expect("tree");
    let mut buf = [0u8; 96];
    assert_eq!(i2c_rtc_path(&fdt, &mut buf), Some("/soc/i2c@d401d800/pmic@41/rtc"));
}

#[test]
fn a_tree_without_the_function_names_none() {
    let fdt = Fdt::new(NONE).expect("tree");
    assert_eq!(i2c_rtc_path(&fdt, &mut [0u8; 96]), None);
}

#[test]
fn test_reject_rtc_path_longer_than_the_buffer() {
    let fdt = Fdt::new(TREES).expect("tree");
    assert_eq!(i2c_rtc_path(&fdt, &mut [0u8; 8]), None);
}

#[test]
fn the_write_waits_for_the_next_whole_second() {
    // The clock read 100.25 s at monotonic 7 s: the next second is 101 at 7.75 s.
    let plan = next_second(100_250_000_000, 7_000_000_000);
    assert_eq!(plan, WritePlan { at_mono_ns: 7_750_000_000, epoch_s: 101 });
    // On a whole second: now.
    assert_eq!(next_second(100_000_000_000, 7), WritePlan { at_mono_ns: 7, epoch_s: 100 });
}

#[test]
fn test_reject_rtc_readback_off() {
    assert!(readback_ok(1_000, 1_000, 2));
    assert!(readback_ok(1_000, 1_002, 2));
    assert!(!readback_ok(1_000, 1_003, 2), "ran ahead");
    assert!(!readback_ok(1_000, 999, 2), "behind what was written");
}
