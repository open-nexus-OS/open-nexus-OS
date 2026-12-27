// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A WiFi driver without its chip (RFC-0136, ADR-0115). Between the user's settings, the
//! vault, the surfaces and the 802.11 station there is nothing that depends on a chip: it is here,
//! once, and every WiFi driver links it. The driver of a chip adds the registers: it hands in what
//! the air brought, and carries out the actions that come back.
//!
//! `desk` decides and joins, `asks` are its requests to other services and their answers, `port` is
//! the stack's device ring; all three are pure. `os` binds them to the endpoints.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/ — the desk on the model's air with the real records and the real vault's
//!   frames; the port in `wlansimd`'s tests/card.rs, against the stack's side; QEMU
//!   `SELFTEST: wlan sim join ok`
//! RFC: docs/rfcs/RFC-0136-the-wifi-control-contract-what-the-user-wants-lives-in-settings-what-is-lives-in-the-driver.md

#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod asks;
pub mod desk;
pub mod port;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os;
