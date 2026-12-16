// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd's host suites (TASK-0138 P1) — one test target, so the model compiles once:
//! the register words against the measured idle words, the descriptor verdicts with their
//! rejects, MDIO's bounded transaction, the PHY's link machine against the model PHY, the
//! node's binding against the board's tree and synthetic ones, and the descriptor rings against
//! the DMA engine under the non-coherent cache model, and the device (start, pass, link) on
//! the model MAC with its interrupt line.
//! OWNERS: @runtime @drivers

mod model;

#[path = "host/counters.rs"]
mod counters;
#[path = "host/desc.rs"]
mod desc;
#[path = "host/device.rs"]
mod device;
#[path = "host/mdio.rs"]
mod mdio;
#[path = "host/phy.rs"]
mod phy;
#[path = "host/regs.rs"]
mod regs;
#[path = "host/rings.rs"]
mod rings;
#[path = "host/tree.rs"]
mod tree;
