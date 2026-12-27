// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `wlansimd`, the simulated radio (RFC-0136, ADR-0115): a WiFi driver whose chip is a
//! model. Everything above the chip is what the board runs: the desk and the loop of `wlan-driver`,
//! the 802.11 station of `nexus-wlan`, the device ring to the stack. Below it are the air, the
//! access points and the small network of `nexus-wlan-model`. So the whole way from Settings to a
//! lease is proven on QEMU, on a machine that has no radio.
//!
//! It is a network driver like any other to init and to the stack, and holds no device. init binds
//! it on a machine whose loader's profile asks for it, and on no other.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/card.rs (a lease's frames through the ring); QEMU
//!   `SELFTEST: wlan sim join ok`

#![cfg_attr(not(any(test, nexus_env = "host")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod card;
pub mod networks;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
pub mod os;
