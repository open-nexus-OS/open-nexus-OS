// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `wifid` — the WiFi chip's driver PROCESS (ADR-0115). The chip sits behind the SD host
//! service, so this process has no register window, no interrupt line and no DMA memory: it opens
//! the function there and works through the transport's rings (RFC-0135). It starts the chip once,
//! from cold, and has no way back from an error: it ends, its supervisor starts the next one, and
//! that one's open resets the chip.
//!
//! `driver` (the chip under one loop), `air` (its radio and the station on it), `firmware` and
//! `control` are pure and host-tested against the model chip; `os` binds them to the endpoints.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P2: it lists the networks in reach; it joins none yet)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host.rs — the start to the first answer over the real rings, a scan, what
//!   ends the driver, the rejects; board: `wifid: firmware up (`, `wifid: radio up (`,
//!   `wifid: ready (`, `wifid: scan done (`
//! RFC: docs/rfcs/RFC-0135-the-sdio-transport-a-function-s-driver-is-a-client-of-the-sd-host-service.md

#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod air;
pub mod control;
pub mod driver;
pub mod firmware;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os;
