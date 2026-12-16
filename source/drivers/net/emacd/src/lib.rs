// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `emacd` — the Ethernet MAC driver PROCESS (RFC-0105 §1 and its 2026-12-14
//! amendment, ADR-0106, TASK-0138). It is the one holder of the board's MAC: its register window
//! (`device.mmio.net`), its interrupt line and its DMA memory (two descriptor rings and the
//! device ring it shares with the stack). It brings the MAC and its PHY up through socd, starts
//! from its own soft reset (a restarted driver takes the device over in any state), moves
//! buffers between the device ring and the descriptor rings without copying, and follows the
//! link over MDIO on declared deadlines — never a poll of an up link.
//!
//! `regs` (the register map), `desc` (descriptor words, every device-written value bounded),
//! `mdio` (one transaction as a step machine), `phy` (the clause-22 link machine) and `tree`
//! (the node's binding) are pure and host-tested; `os_lite` binds them to the capability, the
//! syscalls, socd, i2cd (the MAC address cell) and the loop.
//! `rings` moves buffers between the device ring and the two descriptor rings under the block
//! discipline (a 64-byte block is the CPU's or the device's, never both), host-tested against a
//! non-coherent cache model.
//! `device` is the pure heart the loop drives: the reset-first start, one pass per wake over
//! the interrupt status and both rings (the pass rule), the link machine and the wake counters.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal (the control wire is driverkit's `netring::control`, RFC-0105 §1)
//! TEST_COVERAGE: tests/host/{regs,desc,mdio,phy,tree,rings,device}.rs (one target, tests/host.rs)
//! RFC: docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md

#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]
// No `unsafe`: registers behind `nexus_hal::Bus`, memory behind `nexus_abi::SharedMem`.
#![forbid(unsafe_code)]

extern crate alloc;

pub mod counters;
pub mod desc;
pub mod device;
pub mod mdio;
pub mod phy;
pub mod regs;
pub mod rings;
pub mod tree;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os_lite;
