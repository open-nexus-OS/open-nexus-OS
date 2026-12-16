// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what the MAC's tree node binds (RFC-0105 §1 amendment, RFC-0130): an `rgmii*`
//! `phy-mode` (the delay line is the SoC's glue, so every RGMII variant is the same here), a
//! `phy-handle` naming a PHY at an MDIO address, and where the MAC address comes from — the
//! node's own `local-mac-address` / `mac-address`, else its `mac-address` nvmem cell (the
//! EEPROM's TLV, read through i2cd). Nothing here knows a board: a tree that does not describe
//! these is refused at bind, by name.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1/P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/tree.rs (the board's node; `test_reject_phy_mode_not_rgmii`,
//!   `test_reject_tree_without_phy_handle`, `test_reject_mac_address_zero_or_multicast`)

use nexus_fdt::Node;

/// Where the MAC address comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacSource {
    /// The node carries a valid address itself.
    Tree([u8; 6]),
    /// The node names an nvmem cell: the provider's phandle and the cell's index argument.
    Nvmem { cell: u32, index: u32 },
}

/// The MAC node's binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    /// The PHY's MDIO address (0..=31).
    pub phy_addr: u8,
    /// The PHY node's phandle (socd brings it up by path: its reset pulse).
    pub phy: u32,
    pub mac: MacSource,
}

/// A node the driver refuses to bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeError {
    /// No `phy-mode`, or one that is not an RGMII variant.
    PhyModeNotRgmii,
    /// No `phy-handle`, or one that names no node.
    NoPhyHandle,
    /// The PHY node has no `reg`, or one past MDIO's 31.
    PhyAddress,
    /// Neither a valid address in the node nor a `mac-address` nvmem cell.
    NoMacSource,
}

impl TreeError {
    /// The step name of the `emacd: FAIL (step=..)` line.
    pub const fn step(self) -> &'static str {
        match self {
            TreeError::PhyModeNotRgmii => "phy-mode",
            TreeError::NoPhyHandle => "phy-handle",
            TreeError::PhyAddress => "phy-address",
            TreeError::NoMacSource => "mac-address",
        }
    }
}

/// The binding of the MAC `node`; `by_phandle` resolves a phandle in the same tree.
pub fn bind<'a>(
    node: Node<'a>,
    by_phandle: impl Fn(u32) -> Option<Node<'a>>,
) -> Result<Binding, TreeError> {
    match node.prop_str("phy-mode") {
        Some(mode) if mode.starts_with("rgmii") => {}
        _ => return Err(TreeError::PhyModeNotRgmii),
    }
    let phy = node.prop_u32("phy-handle").ok_or(TreeError::NoPhyHandle)?;
    let phy_node = by_phandle(phy).ok_or(TreeError::NoPhyHandle)?;
    let phy_addr = match phy_node.prop_u32("reg") {
        Some(addr) if addr <= 31 => addr as u8,
        _ => return Err(TreeError::PhyAddress),
    };
    Ok(Binding { phy_addr, phy, mac: mac_source(node)? })
}

fn mac_source(node: Node<'_>) -> Result<MacSource, TreeError> {
    for name in ["local-mac-address", "mac-address"] {
        if let Some(mac) = node.prop(name).and_then(|bytes| <[u8; 6]>::try_from(bytes).ok()) {
            if valid_mac(mac) {
                return Ok(MacSource::Tree(mac));
            }
        }
    }
    let named = node.prop_strs("nvmem-cell-names").position(|name| name == "mac-address");
    if let Some(i) = named {
        // `nvmem-cells = <&cell index>`: two cells per entry for a layout cell with
        // `#nvmem-cell-cells = <1>` (the board's), the phandle first.
        if let (Some(cell), Some(index)) =
            (node.prop_cell("nvmem-cells", 2 * i), node.prop_cell("nvmem-cells", 2 * i + 1))
        {
            return Ok(MacSource::Nvmem { cell, index });
        }
    }
    Err(TreeError::NoMacSource)
}

/// A unicast address that is not all zeros (a multicast bit or zeros would be a lease nobody
/// can answer and a collision on the wire).
pub const fn valid_mac(mac: [u8; 6]) -> bool {
    let zero =
        mac[0] == 0 && mac[1] == 0 && mac[2] == 0 && mac[3] == 0 && mac[4] == 0 && mac[5] == 0;
    !zero && mac[0] & 1 == 0
}
