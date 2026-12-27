// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a session's calls about the machine's interfaces rather than about a socket: an
//! interface's level (`IF_INFO`) and the driver of its radio (`RADIO`).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the bodies in `wire`; netstackd's contract tests; QEMU `apphost: net applied`,
//!   `apphost: wlan applied`

use super::{close, status, wire, CallError, IfInfo, Session};

/// What the stack says about the driver of the machine's radio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioDriver {
    /// The one the client holds is the one that is.
    Same,
    /// Another one: its number, and the SEND half of its request endpoint, the caller's from here
    /// on.
    New { generation: u32, driver: u32 },
    /// There is none now. An interface edge says when there is.
    None,
}

impl Session {
    /// `IF_INFO` of the interface that leads: the one a new connection goes out on (RFC-0137).
    pub fn if_info(&mut self) -> Result<IfInfo, CallError> {
        self.level(&[])
    }

    /// `IF_INFO` of the interface `index`; `Status(NOT_FOUND)` = the machine has none of that number.
    pub fn if_info_of(&mut self, index: u8) -> Result<IfInfo, CallError> {
        self.level(&[index])
    }

    fn level(&self, body: &[u8]) -> Result<IfInfo, CallError> {
        let answer = self.call(wire::OP_IF_INFO, body)?;
        close(answer.cap);
        if answer.status != status::OK {
            return Err(CallError::Status(answer.status));
        }
        IfInfo::decode(answer.body()).ok_or(CallError::Protocol)
    }

    /// `RADIO`: the driver of the machine's radio, if it is another one than `have` (the number of
    /// the one the caller holds, 0 = none). `Status(DENY)` = the caller may not know it.
    pub fn radio(&mut self, have: u32) -> Result<RadioDriver, CallError> {
        let answer = self.call(wire::OP_RADIO, &wire::encode_radio(have))?;
        let generation = wire::decode_radio_reply(answer.body());
        match (answer.status, generation, answer.cap) {
            (status::OK, Some(generation), Some(driver)) => {
                Ok(RadioDriver::New { generation, driver })
            }
            (status::OK, Some(generation), None) if generation == have => Ok(RadioDriver::Same),
            (status::EMPTY, _, cap) => {
                close(cap);
                Ok(RadioDriver::None)
            }
            (status::OK, _, cap) => {
                close(cap);
                Err(CallError::Protocol)
            }
            (other, _, cap) => {
                close(cap);
                Err(CallError::Status(other))
            }
        }
    }
}
