// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `SELFTEST: net tcp listen ok` — a proof that left the stack (TASK-0375 P3): a
//! `TCP_LISTEN` on 127.0.0.1 through the socket contract (the policy seam admits the loopback
//! bind, the stack's loopback interface holds the backlog), answered with a listener handle,
//! then closed. Printed only after the stack answered `OK` with a handle.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU marker `SELFTEST: net tcp listen ok`.

use nexus_net::client::TcpOptions;
use nexus_net::wire::WireAddr;

use super::Net;

/// A loopback port of the harness's own (inside its `net.bind` loopback range).
const LISTEN_PORT: u16 = 19_091;

/// `true` when the listen was answered with a listener.
pub(crate) fn tcp_listen_probe(net: &mut Net) -> bool {
    let at = WireAddr { ip: [127, 0, 0, 1], port: LISTEN_PORT };
    match net.session.tcp_listen(at, 1, TcpOptions::default()) {
        Ok(listener) => {
            let _ = net.session.close(listener.handle());
            true
        }
        Err(_) => false,
    }
}
