// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Resolution and the order of the checks against the board's tree.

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
    assert_eq!(device::controllers(&fdt).count(), 1, "bus 8 is disabled until TASK-0299");
    let t = device::admit(&d, &read(0, 256), true).unwrap();
    assert_eq!((t.addr, t.offset_len, t.offset[0], t.read, t.count), (0x50, 1, 0, true, 256));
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
