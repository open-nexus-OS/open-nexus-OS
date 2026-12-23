// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd's binding (OS target): which MAC the granted window is (the tree's enabled MAC
//! whose page it is), its binding (`tree::bind`: RGMII, the PHY and its address, where the MAC
//! address is), socd bringing the MAC's node and then its PHY's up, the MAC address (the node's
//! own, or the EEPROM cell read through i2cd and checked as an ONIE container) and the line
//! ([`bind`]); then, once the MAC was reset and claimed, the DMA memory made for this device
//! ([`memory`]): two descriptor rings (one run each) and the device ring shared with the stack.
//! Nothing here writes a MAC register.
//! No address byte is ever printed (RFC-0130 Security): the lines name the source, not the value.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1/P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the halves it binds are host-tested (tests/host.rs); board `emacd: ready`

extern crate alloc;

use alloc::sync::Arc;

use nexus_abi::{CapQuery, DmaCoherence, DmaVmo, MappedMem, MmioWindow, Tenure};
use nexus_driverkit::netring::{object_bytes, DriverSide, NetGeometry, MAX_MTU};
use nexus_driverkit::{DmaShared, MmioAt, Zicbom};
use nexus_fdt::{Fdt, Node};
use nexus_service_topology::slots;
use nexus_wire::soc;

use crate::device::Device;
use crate::rings::{FrameCache, Rings, RING_BYTES};
use crate::tree::{self, MacSource};

/// The capability kind of a device window (`CapQuery::kind_tag`).
const KIND_DEVICE_MMIO: u32 = 2;
/// The grant's granularity (RFC-0017).
const PAGE: u64 = 4096;
/// Buffers of the device ring: the receive ring's 1024 descriptors armed to the low-water mark
/// and transmit in flight beside them.
pub(super) const BUFFERS: u16 = 2048;
/// The EEPROM bytes read for the container (a 2-kbit part: all of it).
const EEPROM_BYTES: usize = 256;
const NONCE_GLUE_MAC: u32 = 1;
const NONCE_GLUE_PHY: u32 = 2;
const NONCE_EEPROM: u32 = 3;

/// The device ring's frame maintenance for this MAC: Zicbom over the shared mapping when the
/// device does not snoop, nothing when it does.
pub(super) struct Frames {
    mem: Arc<MappedMem>,
    block: Option<usize>,
}

impl FrameCache for Frames {
    fn clean(&self, at: usize, len: usize) {
        if let Some(block) = self.block {
            self.mem.clean(at, len, block);
        }
    }
    fn flush(&self, at: usize, len: usize) {
        if let Some(block) = self.block {
            self.mem.flush(at, len, block);
        }
    }
}

type EmacRings = Rings<DmaVmo, Zicbom, Arc<MappedMem>, Frames>;
pub(super) type Emac = Device<MmioAt, DmaVmo, Zicbom, Arc<MappedMem>, Frames>;

/// What the MAC is started with, known before its reset: no memory, no register written.
#[derive(Clone, Copy)]
pub(super) struct Wiring {
    pub mac: [u8; 6],
    pub phy_addr: u8,
    coherence: DmaCoherence,
}

/// A bound MAC: its registers (reset not begun), its wiring, its line.
pub(super) struct Bound {
    pub regs: MmioAt,
    pub wiring: Wiring,
    pub irq: u32,
    /// Where the address came from (`tree` or `eeprom`), for the ready line.
    pub mac_from: &'static str,
}

/// Why binding stopped: the step of `emacd: FAIL (step=..)` and, for a peer's answer, its code.
pub(super) struct BindError {
    pub step: &'static str,
    pub code: Option<u8>,
}

fn at(step: &'static str) -> BindError {
    BindError { step, code: None }
}

fn coded(step: &'static str, code: u8) -> BindError {
    BindError { step, code: Some(code) }
}

/// socd's `BRING_UP` of `node`; done or not needed both pass.
fn bring_up(node: Node<'_>, nonce: u32, step: &'static str) -> Result<(), BindError> {
    let mut buf = [0u8; 96];
    let path = node.path_into(&mut buf).ok_or(at(step))?;
    match nexus_ipc::socd::bring_up(slots::emacd::SOCD.send, slots::emacd::REPLY, path, nonce) {
        Ok(r) if matches!(r.status, soc::STATUS_OK | soc::STATUS_NOT_NEEDED) => Ok(()),
        Ok(r) => Err(coded(step, r.status)),
        Err(_) => Err(coded(step, 255)),
    }
}

/// The address in the EEPROM cell `cell` (a layout cell inside the EEPROM's `nvmem-layout`),
/// `index` added to the container's base address (RFC-0130).
fn mac_from_eeprom(fdt: &Fdt<'_>, cell: u32, index: u32) -> Result<[u8; 6], BindError> {
    // cell → its `nvmem-layout` → the EEPROM device node i2cd serves by path.
    let eeprom = fdt
        .node_by_phandle(cell)
        .and_then(|c| c.parent())
        .and_then(|layout| layout.parent())
        .ok_or(at("mac-cell"))?;
    let mut buf = [0u8; 96];
    let path = eeprom.path_into(&mut buf).ok_or(at("mac-cell"))?;
    let mut bytes = [0u8; EEPROM_BYTES];
    let read = nexus_ipc::i2c::read(
        slots::emacd::I2CD.send,
        slots::emacd::REPLY,
        path,
        0,
        &mut bytes,
        NONCE_EEPROM,
    );
    let mac = match read {
        Ok(()) => nvmem::onie::Container::parse(&bytes)
            .and_then(|c| c.mac_address(index))
            .map_err(|_| at("mac-tlv")),
        Err(nexus_ipc::i2c::I2cError::Status(status)) => Err(coded("mac-read", status)),
        Err(_) => Err(coded("mac-read", 255)),
    };
    // The serial and the address were in these bytes: gone before anything else runs.
    bytes.fill(0);
    let mac = mac?;
    if tree::valid_mac(mac) {
        Ok(mac)
    } else {
        Err(at("mac-tlv"))
    }
}

/// The enabled MAC whose page the window is.
fn node_of<'t>(fdt: &Fdt<'t>, base: u64) -> Option<Node<'t>> {
    fdt.find_compatible(slots::emacd::COMPATIBLES)
        .filter(|n| n.is_enabled())
        .find(|n| n.reg(0).ok().flatten().is_some_and(|r| r.addr & !(PAGE - 1) == base))
}

/// One descriptor ring: one run (the ring base register takes one address).
fn desc_ring(
    tenure: &Tenure,
    coherence: DmaCoherence,
) -> Result<DmaShared<DmaVmo, Zicbom>, BindError> {
    let vmo = DmaVmo::contiguous(tenure, RING_BYTES).map_err(|_| at("desc-dma"))?;
    DmaShared::new(vmo, coherence, Zicbom).map_err(|_| at("coherence"))
}

/// The memory of the claimed MAC: its rings over the device ring, and that ring's object for
/// the stack.
pub(super) fn memory(
    tenure: &Tenure,
    wiring: &Wiring,
) -> Result<(EmacRings, Arc<MappedMem>), BindError> {
    let coherence = wiring.coherence;
    let block = match coherence {
        DmaCoherence::Coherent => None,
        DmaCoherence::Maintained { block } => Some(block),
        DmaCoherence::Unmaintainable => return Err(at("coherence")),
    };
    let (tx, rx) = (desc_ring(tenure, coherence)?, desc_ring(tenure, coherence)?);
    let bytes = object_bytes(BUFFERS).ok_or(at("ring-dma"))?;
    let object = DmaVmo::anonymous(tenure, bytes)
        .or_else(|_| DmaVmo::contiguous(tenure, bytes))
        .map_err(|_| at("ring-dma"))?;
    let object = Arc::new(MappedMem::of_dma(object));
    let geo = NetGeometry {
        buf_count: BUFFERS,
        head_room: 0,
        tail_room: 0,
        mtu: MAX_MTU,
        mac: wiring.mac,
    };
    let ring = DriverSide::create(object.clone(), geo).map_err(|_| at("ring"))?;
    let frames = Frames { mem: object.clone(), block };
    let rings =
        Rings::new(tx, rx, ring, object.clone(), object.runs(), frames).map_err(|_| at("rings"))?;
    Ok((rings, object))
}

pub(super) fn bind() -> Result<Bound, BindError> {
    let dtb = nexus_abi::device_tree::map_read_only(slots::emacd::DEVICE_TREE).ok_or(at("tree"))?;
    let fdt = Fdt::new(dtb).map_err(|_| at("tree"))?;
    let mut info = CapQuery::default();
    if nexus_abi::cap_query(slots::emacd::MMIO, &mut info).is_err()
        || info.kind_tag != KIND_DEVICE_MMIO
    {
        return Err(at("window"));
    }
    let node = node_of(&fdt, info.base).ok_or(at("node"))?;
    let reg = node.reg(0).ok().flatten().ok_or(at("node"))?;
    let binding = tree::bind(node, |h| fdt.node_by_phandle(h)).map_err(|e| at(e.step()))?;
    // The MAC's clocks and reset first (MDIO runs on them), then the PHY's reset pulse.
    bring_up(node, NONCE_GLUE_MAC, "glue-mac")?;
    let phy = fdt.node_by_phandle(binding.phy).ok_or(at("phy-handle"))?;
    bring_up(phy, NONCE_GLUE_PHY, "glue-phy")?;
    let (mac, mac_from) = match binding.mac {
        MacSource::Tree(mac) => (mac, "tree"),
        MacSource::Nvmem { cell, index } => (mac_from_eeprom(&fdt, cell, index)?, "eeprom"),
    };

    let coherence =
        nexus_abi::device_dma_coherence(slots::emacd::MMIO).map_err(|_| at("coherence"))?;
    if matches!(coherence, DmaCoherence::Unmaintainable) {
        return Err(at("coherence"));
    }

    let len = usize::try_from(info.len).map_err(|_| at("window"))?;
    let window = MmioWindow::map(slots::emacd::MMIO, 0, len).map_err(|_| at("map"))?;
    let offset = usize::try_from(reg.addr - info.base).map_err(|_| at("node"))?;
    if info.irq == 0 || nexus_abi::irq_bind(info.irq, slots::emacd::IRQ_NOTIFY).is_err() {
        return Err(at("irq"));
    }
    let wiring = Wiring { mac, phy_addr: binding.phy_addr, coherence };
    Ok(Bound { regs: MmioAt::new(window, offset), wiring, irq: info.irq, mac_from })
}
