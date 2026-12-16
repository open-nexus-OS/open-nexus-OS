// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `SELFTEST: net resolve ok` — the board's name resolution through the stack
//! (TASK-0138 P2, RFC-0105 §2 `RESOLVE`): the session asks the stack for one A record of the
//! reserved documentation name, the stack asks the name servers its lease named (the seam's
//! `net.connect` decision on port 53 for this client), and a `RESOLVED` event with the request's
//! tag, status 0 and a non-zero address comes back before the harness's FAIL witness. A refused
//! request, a status, no answer: `SELFTEST: net resolve FAIL` — never an `ok` without the address.
//! The answer's address is not printed (it says nothing the proof needs).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: board marker `SELFTEST: net resolve ok|FAIL`; netstackd's resolve contract tests.

use nexus_net::layout::{event, SESSION_SOCK};

use super::{Net, STEP_MS};

/// A name every public resolver answers and no company owns (reserved for documentation).
const NAME: &[u8] = b"example.com";
const TAG: u32 = 0x4E58_0001;

pub(crate) fn resolve_probe(net: &mut Net) -> Result<(), ()> {
    net.session.resolve(TAG, NAME).map_err(|_| ())?;
    let answer = net
        .wait_for(STEP_MS * 2, |e| {
            e.sock == SESSION_SOCK && e.kind == event::RESOLVED && e.a == TAG
        })
        .ok_or(())?;
    if answer.flags == 0 && answer.b != 0 {
        Ok(())
    } else {
        Err(())
    }
}
