// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The node's binding: the board's MAC node, and the synthetic nodes it refuses by name.

use emacd::tree::{self, Binding, MacSource, TreeError};
use nexus_fdt::Fdt;

const BOARD: &[u8] = include_bytes!("../../../../../libs/nexus-fdt/tests/goldens/bpi-f3.dtb");
const SYNTHETIC: &[u8] = include_bytes!("../trees/binding.dtb");

fn bind(fdt: &Fdt<'_>, path: &str) -> Result<Binding, TreeError> {
    let node = fdt.node_at_path(path).unwrap();
    tree::bind(node, |h| fdt.node_by_phandle(h))
}

/// The board's first MAC binds its PHY at MDIO address 1 and its address from the EEPROM's
/// `mac-address` cell, index 0 (the second port would be index 1).
#[test]
fn the_board_mac_binds_its_phy_and_the_eeprom_cell() {
    let fdt = Fdt::new(BOARD).unwrap();
    let b = bind(&fdt, "/soc/network-bus/ethernet@cac80000").unwrap();
    assert_eq!(b.phy_addr, 1);
    let phy = fdt.node_by_phandle(b.phy).unwrap();
    assert!(phy.is_compatible("ethernet-phy-ieee802.3-c22"));
    let MacSource::Nvmem { cell, index } = b.mac else { panic!("{:?}", b.mac) };
    assert_eq!(index, 0);
    assert_eq!(fdt.node_by_phandle(cell).unwrap().name(), "mac-address");
}

#[test]
fn a_valid_address_in_the_node_wins_and_an_invalid_one_falls_to_the_cell() {
    let fdt = Fdt::new(SYNTHETIC).unwrap();
    let b = bind(&fdt, "/mac-in-tree").unwrap();
    assert_eq!((b.phy_addr, b.mac), (3, MacSource::Tree([2, 0, 0, 0, 0, 1])));
    let b = bind(&fdt, "/mac-zero-then-cell").unwrap();
    assert!(matches!(b.mac, MacSource::Nvmem { index: 1, .. }), "{:?}", b.mac);
}

#[test]
fn test_reject_phy_mode_not_rgmii() {
    let fdt = Fdt::new(SYNTHETIC).unwrap();
    assert_eq!(bind(&fdt, "/mac-sgmii"), Err(TreeError::PhyModeNotRgmii));
}

#[test]
fn test_reject_tree_without_phy_handle() {
    let fdt = Fdt::new(SYNTHETIC).unwrap();
    assert_eq!(bind(&fdt, "/mac-no-phy"), Err(TreeError::NoPhyHandle));
    assert_eq!(bind(&fdt, "/mac-phy-past-31"), Err(TreeError::PhyAddress));
}

#[test]
fn test_reject_mac_address_zero_or_multicast() {
    assert!(!tree::valid_mac([0; 6]));
    assert!(!tree::valid_mac([0x01, 0, 0x5e, 0, 0, 1]));
    assert!(tree::valid_mac([0x02, 0, 0, 0, 0, 1]));
    let fdt = Fdt::new(SYNTHETIC).unwrap();
    assert_eq!(bind(&fdt, "/mac-multicast"), Err(TreeError::NoMacSource));
}
