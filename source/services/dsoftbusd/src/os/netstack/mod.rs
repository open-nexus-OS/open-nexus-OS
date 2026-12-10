// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: dsoftbusd's socket glue over THE client library (`nexus_net::client`, RFC-0105 §2):
//! one session on the declared `NET_EVENTS` pair, thin TCP/UDP steps that wait for their
//! socket's event, and the pure rules of those waits. No private wire: the v1 nonce RPC
//! (`rpc.rs`), its frame validation and its handle newtypes are gone (TASK-0370 P1).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `rules` host-tested; the steps on QEMU through dsoftbusd's markers.
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

pub(crate) mod rules;
pub(crate) mod stream_io;
pub(crate) mod udp_io;

pub(crate) use nexus_net::client::{Session, Tcp, Udp};
pub(crate) use stream_io::{close, stream_read_exact, stream_write_all};

/// Opens dsoftbusd's ONE session with netstackd: `OPEN` moves the SEND half of the declared
/// `NET_EVENTS` pair; requests and answers run on the declared reply inbox (number 0).
pub(crate) fn open_session() -> Result<Session, ()> {
    use nexus_service_topology::slots::dsoftbusd::{NETSTACKD, NET_EVENTS, REPLY};
    Session::open(NETSTACKD.send, REPLY, NET_EVENTS, 0).map_err(|_| ())
}
