// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! RFC-0033 DriverKit core — the shared "submit + fence + buffers + QoS" contract.
//!
//! CONTEXT: Every accelerator device-class server (GPU/NPU/VPU/Audio) needs the same
//! plumbing: a **bounded in-flight submit ring** with per-slot lifecycle + backpressure,
//! **completion tracking** that a timeline fence can mirror, **buffer budgets**, and **QoS**
//! hints. Today gpud's `CtrlQueue` (ADR-0032) is a one-off prototype of exactly this. This
//! crate promotes that pattern into a reusable, device-agnostic library so a device server
//! shrinks to just MMIO / command-encoding / reset — the ring, fences, budgets, and tracing
//! hooks live here.
//!
//! OWNERS: @kernel @runtime @drivers
//! STATUS: Draft (RFC-0033 Phase 3) — host-first contract; consumers wired in Phase 4 (#49).
//! API_STABILITY: Unstable
//! TEST_COVERAGE: golden host tests (`cargo test -p nexus-driverkit`) — the deterministic
//!   oracle; QEMU proves the gpud/windowd integration later.
//!
//! DESIGN: This crate is **pure and `no_std`**, allocation-free but for one table — the GPU
//! context's binding table ([`gpu::VmSpace`]), which grows from the heap as a context binds
//! (ADR-0093, TASK-0351 P2) — [`SubmitRing`] is a fixed
//! 32-slot busy-bitmask + round-robin allocator (a faithful generalisation of gpud's ring),
//! [`BufferBudget`] is bounded counters, [`Qos`] is an enum + depth policy, [`DmaBuffer`]
//! (TASK-0286 P4b) moves DMA memory between CPU and device ownership by value and does the
//! cache maintenance a non-coherent device needs at exactly those transitions (the memory and
//! the instructions come from `nexus-abi`: `DmaVmo`, Zicbom); [`DmaShared`] (TASK-0328) is
//! memory a controller and the CPU share for its lifetime — rings, contexts — maintained per
//! entry (`publish` / `observe`) instead of per hand-over. None of it touches
//! MMIO, the router, or the scheduler: the device server drives `try_alloc`/`complete` from
//! its own submit/harvest path, and signals a kernel timeline fence (`nexus_abi::fence_signal`)
//! to [`SubmitRing::completed`] so consumers can `fence_wait`. Keeping the contract pure makes
//! the host the deterministic oracle (RFC-0033 §Proof); see
//! `docs/testing/README.md`.
//!
//! ```
//! use nexus_driverkit::{SubmitRing, Qos};
//! let mut ring = SubmitRing::new(4);
//! // Producer: reserve a slot (backpressure when full), encode + submit the command.
//! let (slot, ticket) = ring.try_alloc().expect("ring not full");
//! // ... device-specific: encode command into slot, ring doorbell ...
//! // Consumer/harvest: the device reported `slot` done.
//! let done = ring.complete(slot).unwrap();
//! assert_eq!(done, ticket);
//! assert_eq!(ring.completed(), 1); // the value a completion fence is signalled to
//! let _ = Qos::Frugal.target_depth(ring.capacity()); // 1 in-flight → low power
//! ```

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod buffers;
/// What the control frames of every driver's wire have in common.
mod control;
mod dma;
/// RFC-0101: the GPU's device-side vocabulary and the context's own address space.
pub mod gpu;
mod mmio;
/// RFC-0105 §1: the network device ring — descriptors and buffer ownership per side.
pub mod netring;
mod qos;
mod ring;
/// RFC-0135: the SDIO transport between the SD host service and a function's driver.
pub mod sdio;
mod shared;
/// RFC-0125: the single-producer/single-consumer ring two processes share.
pub mod shared_ring;

pub use buffers::{BufferBudget, BufferError};
pub use control::{from_harness, CRASH_EXIT};
pub use dma::{CacheOps, Direction, DmaBuffer, DmaError, DmaMemory, InFlight, Zicbom};
// RFC-0134: a driver claims its device after its reset, before it names memory to it.
pub use nexus_abi::{Quiesced, Tenure};
// TASK-0328 U1 (RFC-0099 §3): memory a controller and the CPU share for its lifetime.
pub use shared::DmaShared;
// TASK-0251 P2 (the MMIO seam): the one register bus every driver maps its window through.
pub use mmio::{Mmio, MmioAt, MmioSet, FLOATING};
pub use qos::Qos;
pub use ring::{RingError, Slot, SubmitRing, Ticket, MAX_SLOTS};
