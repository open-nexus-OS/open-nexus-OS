// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std)]
#![deny(unsafe_code)]

//! CONTEXT: socket contract v2's stack half (RFC-0105): socket storage (`store`), TCP sockets
//! against their objects (`tcp`), and the engine over the device ring (`engine`, `phy_ring`,
//! `phy_loop`, `udp`, `dhcp`, `icmp`, `copies`). netstackd is its one user; the device belongs
//! to the driver process (`virtionetd`) — this crate holds no MMIO, no DMA, no device capability.
//! OWNERS: @runtime
//! STATUS: Bring-up
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/tcp_window.rs` (store + tcp, host), `tests/through.rs` (the engine
//!   between a mock driver and client windows, host); netstackd's host tests drive it through
//!   the control plane.
//!
//! Design constraints:
//! - The `nexus-net` crate is the **contract**; this crate is the stack's backend.
//! - Unsafe is denied crate-wide and allowed in exactly one module: `store` (the socket
//!   objects' memory).
//!
//! Host builds:
//! - Every module builds on the host (host tests); only `store`'s object creation and mapping
//!   differ per `nexus_env`.

// Host-first deterministic tests live in this crate (unit tests only). They do NOT expose any
// runtime API on the host; they only validate integration logic that must remain deterministic.
#[cfg(test)]
mod host_tests;

extern crate alloc;

/// The choke point (and counters) of every payload copy of ours.
pub mod copies;
/// The NIC's address: DHCPv4 or the declared static profile.
pub mod dhcp;
/// `RESOLVE`: the lease's name servers through the library's DNS socket (RFC-0105 §2).
pub mod dns;
/// The stack engine: both interfaces, one bounded turn, the one deadline.
pub mod engine;
/// What the NIC carried, as notes for the caller's log (no address, no payload byte).
pub mod frame_note;
/// `PING`: echo with give-up.
pub mod icmp;
/// `lo`: the loopback device.
pub mod phy_loop;
/// The library's device over the device ring, in place.
pub mod phy_ring;
/// The scripted DHCP and name server of the host tests (feature `scripted-peers`).
#[cfg(feature = "scripted-peers")]
pub mod scripted;
/// Socket storage: the objects' memory, lent once to the library (the one unsafe module).
#[allow(unsafe_code)]
pub mod store;
/// TCP sockets against their objects: the window protocol over the library's buffers.
pub mod tcp;
/// UDP sockets against their objects' record rings.
pub mod udp;

/// The library's TCP connection state, as [`engine::EngineEvent::TcpState`] reports it — the
/// stack service reads CONNECTED / ACCEPTED / CLOSED from it without a library dependency of
/// its own.
pub use smoltcp::socket::tcp::State as TcpState;
/// The library's duration, for [`tcp::TcpOptions::keep_alive`].
pub use smoltcp::time::Duration as LibDuration;
