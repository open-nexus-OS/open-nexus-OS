// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `virtionetd` — the virtio-net driver PROCESS (RFC-0105 §1, ADR-0106). It is the one
//! holder of the network card: its register window (`device.mmio.net`), its interrupt line and
//! its DMA memory. It makes the device ring object, hands a clone to the stack (`ATTACH`) and
//! from then on moves buffers: what the stack lends for receive goes to the device's receive
//! queue, what it queues for send to the transmit queue, and what the device returns is
//! completed into the done rings. Frames are never copied: a descriptor names a buffer.
//! It waits in ONE service loop on its interrupt and the ring's doorbell — no timer, no period.
//!
//! `queue` (a split virtqueue over shared memory), `device` (the card between its queues and
//! the ring) are pure and host-tested (the control frames are `nexus_driverkit::netring::control`); `os` binds them to the
//! capability, the syscalls and the loop.
//! OWNERS: @runtime @drivers
//! STATUS: Functional (TASK-0375 P2)
//! API_STABILITY: Internal (the control wire is driverkit's `netring::control`, RFC-0105 §1)
//! TEST_COVERAGE: tests/queue.rs (the device's used ring bounded), tests/device.rs (frames both
//!   ways, the interrupt completed only after the drain); QEMU:
//!   `virtionetd: ready`, `net: virtio-net up`
//! RFC: docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md

#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]
// No `unsafe`: registers behind `nexus_driverkit::Mmio`, memory behind `nexus_abi::SharedMem`.
#![forbid(unsafe_code)]

extern crate alloc;

pub mod device;
pub mod queue;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os;
