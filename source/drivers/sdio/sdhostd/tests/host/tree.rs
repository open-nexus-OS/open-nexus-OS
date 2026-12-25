// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The hosts of the granted page, from the board's own tree.

use nexus_fdt::Fdt;
use sdhostd::tree::hosts;
use storage_sdhci::sdio::Speed;
use storage_sdhci::Layer;

const BOARD: &[u8] = include_bytes!("../../../../../libs/nexus-fdt/tests/goldens/bpi-f3.dtb");
const VIRT: &[u8] = include_bytes!("../../../../../libs/nexus-fdt/tests/goldens/virt.dtb");
const PAGE: u64 = 0xd428_0000;

#[test]
fn the_boards_page_holds_the_card_slot_and_the_function() {
    let fdt = Fdt::new(BOARD).unwrap();
    let hosts = hosts(&fdt, PAGE, 0x1000).unwrap();
    let offsets: Vec<usize> = hosts.iter().map(|h| h.offset).collect();
    assert_eq!(offsets, [0x000, 0x800]);
    assert_eq!((hosts.function.offset, hosts.bus_width), (0x800, 4));
    assert_eq!((hosts.layer, hosts.ceiling), (Layer::K1NoMmc, Speed::High));
}

/// The slot's own bound, put where the tree has another cell of four bytes.
#[test]
fn a_slot_wired_for_less_is_driven_slower() {
    let mut dtb = BOARD.to_vec();
    let name = b"max-frequency\0";
    // The function's `bus-width` cell under another name: same length in the block of strings.
    let strings = u32::from_be_bytes(dtb[12..16].try_into().unwrap()) as usize;
    let at = dtb[strings..].windows(10).position(|w| w == b"bus-width\0").unwrap();
    let names = dtb.len();
    dtb.extend_from_slice(name);
    let size = (dtb.len() - strings) as u32;
    let total = dtb.len() as u32;
    dtb[4..8].copy_from_slice(&total.to_be_bytes());
    dtb[32..36].copy_from_slice(&size.to_be_bytes());
    let (from, to) = (at as u32, (names - strings) as u32);
    // With its token in front: the aliases carry the name too.
    let node = dtb.windows(17).position(|w| w == b"\0\0\0\x01mmc@d4280800\0").unwrap();
    let cell = [&3u32.to_be_bytes()[..], &4u32.to_be_bytes(), &from.to_be_bytes()].concat();
    let prop = node + dtb[node..].windows(12).position(|w| *w == cell[..]).unwrap();
    dtb[prop + 8..prop + 12].copy_from_slice(&to.to_be_bytes());
    dtb[prop + 12..prop + 16].copy_from_slice(&25_000_000u32.to_be_bytes());
    let fdt = Fdt::new(&dtb).unwrap();
    let hosts = hosts(&fdt, PAGE, 0x1000).unwrap();
    assert_eq!((hosts.ceiling, hosts.bus_width), (Speed::Default, 1));
}

#[test]
fn test_reject_a_window_without_the_function_or_cut_through_a_host() {
    let fdt = Fdt::new(BOARD).unwrap();
    // The system disk's page: its host admits more than an SDIO card.
    assert_eq!(hosts(&fdt, 0xd428_1000, 0x1000).err(), Some("no-sdio-host"));
    // Half of the function's registers.
    assert_eq!(hosts(&fdt, PAGE, 0x900).err(), Some("reg"));
    assert_eq!(hosts(&fdt, u64::MAX - 1, 0x1000).err(), Some("window"));
    let virt = Fdt::new(VIRT).unwrap();
    assert_eq!(hosts(&virt, PAGE, 0x1000).err(), Some("no-sdio-host"));
}
