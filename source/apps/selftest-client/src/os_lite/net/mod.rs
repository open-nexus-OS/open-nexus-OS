// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Networking selftest seam (os_lite): every net probe is a socket contract v2 client
//! (RFC-0105 §2) through THE client library `nexus_net::client` — one session per net phase,
//! opened on the harness's declared `NET_EVENTS` pair (`session::Net`). A probe waits with
//! `Net::wait_for`: ONE waitset over the session's event endpoint and the harness's
//! FAIL-witness timer — the event, or the witness fires and the probe prints its FAIL line. No
//! yield, no retry, no private wire. Events of a socket the probe closed go with it.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU marker ladder via `just test-os`; the client library's host tests.
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md, docs/rfcs/RFC-0038-*.md

pub(crate) mod bulk_tcp;
pub(crate) mod driver_restart;
pub(crate) mod egress;
pub(crate) mod icmp_ping;
pub(crate) mod ingress;
pub(crate) mod ingress_gateway;
pub(crate) mod lab_stream;
pub(crate) mod local_addr;
pub(crate) mod perf;
pub(crate) mod radio_join;
pub(crate) mod resolve;
pub(crate) mod session;
pub(crate) mod tcp_listen;
pub(crate) mod udp_dns;

pub(crate) use session::{Net, STEP_MS};
