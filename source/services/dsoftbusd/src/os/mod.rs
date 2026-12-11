// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's OS side (RFC-0128, ADR-0107): one session path — QUIC-v2 over UDP with
//! discovery that refuses before it trusts — on ONE ServiceLoop (`bus_loop`). Module map:
//!   - `bus_loop`: the state, the loop's members, its three deadline sources, the drained hook;
//!   - `net_io` / `net_rules`: the netstackd session, the two UDP sockets, the event rules;
//!   - `identity`: the static key from the MAC, the device id, ephemeral seeds, connection ids;
//!   - `admission`: announce outcomes, policyd as the admission authority, the announce;
//!   - `sessions`: the fixed table of 16 QUIC-v2 sessions (dial, accept, demux, transmit);
//!   - `streams`: mux v2 over each session and the streams this node serves;
//!   - `gateway`: the stream handlers (samgr, bundle, pkgfs, statefs, obs/logs, obs/metrics,
//!     bus/diag) and their admission order;
//!   - `local_api` / `local_calls`: the selftest's API (wire) and its pending calls;
//!   - `trace`: cross-node trace context and server-side spans;
//!   - `observability`: lines and the legs to metricsd and logd.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: pure parts host-tested under `tests/`; the loop on QEMU (os2vm ladder)
//! ADR: docs/adr/0005-dsoftbus-architecture.md

pub(crate) mod admission;
pub(crate) mod bus_loop;
pub(crate) mod gateway;
pub(crate) mod identity;
pub(crate) mod local_api;
pub(crate) mod local_calls;
pub(crate) mod net_io;
pub(crate) mod net_rules;
pub(crate) mod observability;
pub(crate) mod sessions;
pub(crate) mod streams;
pub(crate) mod trace;
