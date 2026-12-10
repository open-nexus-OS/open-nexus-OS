// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the interface's address as the stack holds it (`IF_INFO`, RFC-0105 §2), for the
//! os2vm classification and the probes that dial the interface. An interface without an address
//! yet is waited for by its `ADDR` event (the session hears the level as its first edge), bounded
//! by the harness's FAIL witness — never polled.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: Indirect via QEMU `just test-os` (os2vm classification, the gateway probes).
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use nexus_net::layout::{event, SESSION_SOCK};
use nexus_net::wire::IfInfo;

use super::{Net, STEP_MS};

/// The interface's address and its full `IF_INFO`, waiting for `ADDR` when there is none yet.
pub(crate) fn local_addr(net: &mut Net) -> Option<([u8; 4], IfInfo)> {
    let mut info = net.session.if_info().ok()?;
    if info.configured().is_none() {
        // DHCP still running: the stack raises `ADDR` when the address is set.
        let is_up = |e: &nexus_net::layout::Event| {
            e.sock == SESSION_SOCK && e.kind == event::ADDR && (e.b >> 8) & 1 == 1
        };
        net.wait_for(STEP_MS * 3, is_up)?;
        info = net.session.if_info().ok()?;
    }
    let ip = info.configured()?;
    // The address level is read: its queued edges are of no further use to the probes.
    net.session.forget(SESSION_SOCK);
    Some((ip, info))
}
