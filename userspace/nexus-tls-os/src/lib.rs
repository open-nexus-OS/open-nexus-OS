// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the device's side of nexus-tls's seams (RFC-0129 "Hosting on the device"): entropy
//! is rngd's (ADR-0108), trusted time is timed's verdict (RFC-0131), the trust set is what the
//! image carries under `pkg:/trust/tls/`. Each adapter is pure over [`Call`], one request and
//! its answer; on the OS that is the consumer's reply inbox ([`ipc::Ipc`]).
//!
//! A consumer builds one `ClientContext` per process:
//! `RngdEntropy::new(call, rngd_slot)` (leaked once, the provider wants `'static`),
//! `TimedClock::new(call, timed_slot)`, `SystemTrust::from_bytes(roots, pins)`, and hands the
//! socket in as `nexus_net::client::Session::io`. It needs its own route and `rng.entropy`.
//!
//! INVARIANTS: entropy is never partial — a fill either wrote every byte from rngd or left
//! zeros and failed, with no retry, no fallback source and no byte of it in a log. Time is
//! timed's or none: every failure of the exchange reads as "no trusted time". This process
//! keeps no generator and no clock of its own (rngd and timed stay the authorities).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/adapters.rs (a faked `Call`, the frames pinned to rngd's and timed's)

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

mod clock;
mod entropy;
pub mod trust;

#[cfg(nexus_env = "os")]
pub mod ipc;

pub use clock::TimedClock;
pub use entropy::{RngdEntropy, ENTROPY_CHUNK};
pub use trust::SystemTrust;

/// One request to a service and its answer.
pub trait Call: Send + Sync {
    /// Sends `req` to the service behind `to` and copies its answer into `out`: the first frame
    /// `is_answer` accepts (anything else on the inbox is not this exchange's and is dropped).
    /// The answer's length, or `None` when the exchange did not complete.
    fn call(
        &self,
        to: u32,
        req: &[u8],
        out: &mut [u8],
        is_answer: &dyn Fn(&[u8]) -> bool,
    ) -> Option<usize>;
}
