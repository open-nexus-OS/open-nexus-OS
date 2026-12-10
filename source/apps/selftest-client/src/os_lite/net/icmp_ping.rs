// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: ICMP echo through the socket contract (TASK-0004; RFC-0105 §2 `PING`): one echo to
//! the gateway `IF_INFO` names; the result is the session's `PING` event (`a` = the sequence,
//! `b` = the round trip in µs or `PING_LOST`). A proof that left the stack (TASK-0375 P3):
//! `SELFTEST: net ping ok` and `SELFTEST: icmp ping ok` are printed only after a `PING` event
//! with a round trip came back; a refusal, a lost echo or the witness is `icmp ping FAIL`.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU markers `SELFTEST: net ping ok`, `SELFTEST: icmp ping ok`.

use nexus_net::layout::{event, PING_LOST, SESSION_SOCK};
use nexus_net::wire::IfInfo;

use super::{Net, STEP_MS};

/// The echo's sequence (the event carries it back).
const SEQ: u32 = 0x4E50;
/// The stack's give-up for the echo.
const GIVE_UP_MS: u32 = 2_000;

/// `Ok(rtt_us)` when the gateway answered.
pub(crate) fn icmp_ping_probe(net: &mut Net, info: Option<&IfInfo>) -> Result<u32, ()> {
    let gateway = info.map(|i| i.gateway).filter(|g| *g != [0; 4]).ok_or(())?;
    net.session.ping(gateway, SEQ, GIVE_UP_MS).map_err(|_| ())?;
    let done = |e: &nexus_net::layout::Event| {
        e.sock == SESSION_SOCK && e.kind == event::PING && e.a == SEQ
    };
    let e = net.wait_for(STEP_MS, done).ok_or(())?;
    if e.b == PING_LOST {
        Err(())
    } else {
        Ok(e.b)
    }
}
