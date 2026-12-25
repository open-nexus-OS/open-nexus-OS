// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The board's second SD host with an SDIO card on it, as the controller model has it:
//! what `sdio.rs` (the card) and `sdio_port.rs` (the transport over it) both start from.
//! OWNERS: @drivers

use storage_sdhci::sdio::{Sdio, Speed};
use storage_sdhci::{Host, HostConfig, Layer};
use storage_sdhci_model::io::IoCard;
use storage_sdhci_model::{k1, machine, ModelBus, ModelHost, Shared, SimPlatform};

pub type Card = Sdio<ModelBus, SimPlatform>;

pub fn on(m: &Shared, layer: Layer, bus_width: u8) -> ModelHost {
    let base_clock_hz = (layer == Layer::K1NoMmc).then_some(375_000_000);
    let config = HostConfig { base_clock_hz, bus_width, hs400es: false, layer };
    let platform = SimPlatform { m: m.clone(), irq: true };
    Host::new(ModelBus(m.clone()), platform, config).unwrap()
}

/// The board's second SD host with a function on it.
pub fn board(card: IoCard) -> (Shared, ModelHost) {
    let m = machine(k1());
    m.borrow_mut().io = Some(card);
    let host = on(&m, Layer::K1NoMmc, 4);
    (m, host)
}

pub fn up(ceiling: Speed) -> (Shared, Card) {
    let (m, host) = board(IoCard::default());
    let mut card = Sdio::init(host, ceiling).map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();
    (m, card)
}
