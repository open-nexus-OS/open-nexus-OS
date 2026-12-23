// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The card bound to this process (OS target): the window init granted, mapped
//! USER|RW; its line bound to `IRQ_NOTIFY`; two DMA objects made for it — the queues (private)
//! and the device ring (shared with the stack) — and the device started on them.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `net: virtio-net up`; the started device itself: tests/device.rs

use alloc::sync::Arc;

use nexus_abi::{CapQuery, DmaVmo, MappedMem, MmioWindow, Tenure, CAP_FLAG_DMA_NONCOHERENT};
use nexus_driverkit::netring::object_bytes;
use nexus_driverkit::Mmio;
use nexus_service_topology::slots;

use crate::device::{Net, Quiet, StartError, BUFFERS, QUEUES_BYTES};
use nexus_driverkit::netring::Drained;

/// The started card on this process's memory.
pub(super) type Card = Net<Mmio, Arc<MappedMem>>;

/// The capability kind of a device window (`CapQuery::kind_tag`).
const KIND_DEVICE_MMIO: u32 = 2;

/// A bound, started card.
pub(super) struct Bound {
    pub(super) card: Card,
    /// The device ring object (its capability is cloned for the stack).
    pub(super) object: Arc<MappedMem>,
    /// The card's interrupt line.
    pub(super) irq: u32,
}

/// Why the card is not bound; `step` names where it stopped.
pub(super) struct BindError {
    pub(super) step: &'static str,
    pub(super) start: Option<StartError>,
}

fn at(step: &'static str) -> BindError {
    BindError { step, start: None }
}

/// Maps the window, binds the line, makes the memory and starts the device (DRIVER_OK).
pub(super) fn bind() -> Result<Bound, BindError> {
    let device = slots::virtionetd::MMIO;
    let mut info = CapQuery::default();
    if nexus_abi::cap_query(device, &mut info).is_err() || info.kind_tag != KIND_DEVICE_MMIO {
        return Err(at("window"));
    }
    // The memory below is shared with the device without cache maintenance.
    if info.flags & CAP_FLAG_DMA_NONCOHERENT != 0 {
        return Err(at("coherence"));
    }
    let len = usize::try_from(info.len).map_err(|_| at("window"))?;
    let window = MmioWindow::map(device, 0, len).map_err(|_| at("map"))?;
    if info.irq == 0 || nexus_abi::irq_bind(info.irq, slots::virtionetd::IRQ_NOTIFY).is_err() {
        return Err(at("irq"));
    }
    let virtio = |e| BindError { step: "virtio", start: Some(e) };
    // The device forgets the driver before this one, then it is claimed, then it is told memory.
    let (quiet, zero) = Quiet::reset(Mmio::new(window)).map_err(virtio)?;
    super::emit(&alloc::format!("virtionetd: found (status={:#x})", zero.found()));
    let tenure = Tenure::claim(device, &zero).map_err(|_| at("claim"))?;
    // The queues: one run (a legacy device takes a page number), never shared.
    let queues = DmaVmo::contiguous(&tenure, QUEUES_BYTES).map_err(|_| at("queue-dma"))?;
    let queues_bus = queues.runs().first().map(|run| run.bus).ok_or(at("queue-dma"))?;
    // The device ring: any runs (a buffer lies inside one page); one run when the object
    // has more runs than a mapping records.
    let bytes = object_bytes(BUFFERS).ok_or(at("ring-dma"))?;
    let object = DmaVmo::anonymous(&tenure, bytes)
        .or_else(|_| DmaVmo::contiguous(&tenure, bytes))
        .map_err(|_| at("ring-dma"))?;
    let queues = Arc::new(MappedMem::of_dma(queues));
    let object = Arc::new(MappedMem::of_dma(object));
    let card = quiet.start(queues, queues_bus, object.clone(), object.runs()).map_err(virtio)?;
    Ok(Bound { card, object, irq: info.irq })
}

/// Completes the interrupt line. Takes the proof that the device was acknowledged and both
/// used rings were then drained to empty (`Net::pass`).
pub(super) fn complete(irq: u32, _drained: Drained) {
    let _ = nexus_abi::irq_complete(irq);
}
