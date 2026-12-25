// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `sdhostd` — the one owner of the SD hosts whose registers share a page (ADR-0114). One
//! of them carries an SDIO card; the driver of its function is another process and reaches it over
//! the SDIO transport (RFC-0135), never over a register. This service resets every host of the
//! page, claims the page, brings the card up and runs what the function's driver puts into the
//! shared rings.
//!
//! `tree` (which hosts the page holds), `page` (the resets that stand before the claim) and
//! `server` (who may open the function, what an open does to the card, the pass over the rings,
//! the lines) are pure and host-tested; `os_lite` binds them to the window, the line, socd, the
//! memory made for the page, and the loop.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! API_STABILITY: Internal (the wire is RFC-0135)
//! TEST_COVERAGE: tests/host.rs — the page's order, the opens, the rejects, the deaths, against the
//!   controller model with a made-up card
//! INVARIANTS:
//! - Every host of the page is reset and read back before the one claim; no memory is named to the
//!   page before it.
//! - The function has one client, by the kernel's word for who sent; an open starts the card from
//!   power-on, and what an earlier open handed out is void.
//! - The process recovers nothing in place: a client that breaks the rings, a card that is gone
//!   end the session; the client starts over.

#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod page;
pub mod server;
pub mod tree;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os_lite;
