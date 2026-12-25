// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What the device tree says about the page this service was granted: every enabled SD
//! host whose registers are in it, and which of them carries the SDIO card — the first that admits
//! nothing else, the rule init chose the page by (`nexus-init`'s `page_group`).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! TEST_COVERAGE: tests/host/tree.rs — the board's tree and its rejects

use nexus_fdt::{Fdt, Node};
use nexus_service_topology::slots::sdhostd::COMPATIBLES;
use storage_sdhci::sdio::Speed;
use storage_sdhci::Layer;

/// The most SD hosts in one window.
pub const MAX_HOSTS: usize = 4;

/// One SD host of the window.
#[derive(Clone, Copy)]
pub struct SdHost<'t> {
    pub node: Node<'t>,
    /// Its registers, from the window's start.
    pub offset: usize,
}

/// The window's SD hosts.
pub struct Hosts<'t> {
    list: [Option<SdHost<'t>>; MAX_HOSTS],
    /// The one with the SDIO card.
    pub function: SdHost<'t>,
    /// The data lines the board wires to it.
    pub bus_width: u8,
    /// What its controller has beside the standard registers.
    pub layer: Layer,
    /// The fastest mode the board wires it for, of those this driver has.
    pub ceiling: Speed,
}

impl<'t> Hosts<'t> {
    /// All of them, in the tree's order.
    pub fn iter(&self) -> impl Iterator<Item = &SdHost<'t>> {
        self.list.iter().flatten()
    }
}

/// The SD hosts in `base..base + len`. `Err` = the step of the failure line.
pub fn hosts<'t>(fdt: &Fdt<'t>, base: u64, len: u64) -> Result<Hosts<'t>, &'static str> {
    let end = base.checked_add(len).ok_or("window")?;
    let mut list = [None; MAX_HOSTS];
    let (mut n, mut function) = (0, None);
    for node in fdt.find_compatible(COMPATIBLES).filter(Node::is_enabled) {
        let reg = node.reg(0).ok().flatten().ok_or("reg")?;
        let last = reg.addr.checked_add(reg.size).ok_or("reg")?;
        if last <= base || reg.addr >= end {
            continue;
        }
        if reg.addr < base || last > end {
            return Err("reg");
        }
        let offset = usize::try_from(reg.addr - base).map_err(|_| "reg")?;
        let host = SdHost { node, offset };
        *list.get_mut(n).ok_or("hosts")? = Some(host);
        n += 1;
        let alone = node.prop("no-sd").is_some() && node.prop("no-mmc").is_some();
        if alone && function.is_none() {
            function = Some(host);
        }
    }
    let function = function.ok_or("no-sdio-host")?;
    // The mmc-controller binding: one line when the node names no width.
    let bus_width = match function.node.prop_u32("bus-width") {
        None | Some(1) => 1,
        Some(4) => 4,
        Some(_) => return Err("bus-width"),
    };
    let k1 = function.node.is_compatible("spacemit,k1-sdhci");
    let layer = if k1 { Layer::K1NoMmc } else { Layer::Standard };
    // The binding's bound for the slot; a node without one leaves it to the host and the card.
    let ceiling = match function.node.prop_u32("max-frequency") {
        Some(hz) if hz < 50_000_000 => Speed::Default,
        _ => Speed::High,
    };
    Ok(Hosts { list, function, bus_width, layer, ceiling })
}
