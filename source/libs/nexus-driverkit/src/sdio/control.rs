// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The control frames of the SDIO transport (RFC-0135, "Control"): `['S','B',1,op]`, an
//! answer `['S','B',1,op|0x80,status,0,0,0]`. A message moves ONE capability, so the client's
//! notify endpoint goes over with `OPEN` and carries both answers; it holds nothing else before
//! the second one came.
//!
//! | op | frame | moved capability | answer, on the client's `BUS_NOTIFY` |
//! |---|---|---|---|
//! | 1 `OPEN` | `53 42 01 01 fn log2` | the SEND half of the client's `BUS_NOTIFY` | `53 42 01 81 st 00 00 00` + the object (`st` = 0) |
//! | 2 `WAKE` | `53 42 01 02` | none | `53 42 01 82 st 00 00 00` + the SEND half of the host's `REQ_NOTIFY` |
//! | 4 `STATS` | `53 42 01 04` | none | none: the service prints its stats line |
//! | 5 `SELFTEST_CRASH` | `53 42 01 05` | none | none: the service ends at once ([`crate::from_harness`]) |
//! | 16 `BUS_GONE` | `53 42 01 10 epoch` | none | none: host to client, on the client's request endpoint |
//!
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P1)
//! API_STABILITY: Unstable (RFC-0135)
//! TEST_COVERAGE: `sdio/tests/control.rs` — round trip and every reject

use crate::control::{head, request as frame};
pub use crate::control::{WireError, ANSWER, ANSWER_LEN};

/// The frame's first two bytes.
pub const MAGIC: [u8; 2] = *b"SB";
/// Opens a function; its number and the block size to set follow.
pub const OP_OPEN: u8 = 1;
/// Asks for the host's doorbell.
pub const OP_WAKE: u8 = 2;
/// Asks for the stats line.
pub const OP_STATS: u8 = 4;
/// Ends the service with its device running; the proof harness's alone.
pub const OP_SELFTEST_CRASH: u8 = 5;
/// The host came back with another epoch; what the client holds is void.
pub const OP_BUS_GONE: u8 = 0x10;

/// The answer's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    Ok = 0,
    /// The sender is not this function's client, or the arguments are outside the contract.
    Refused = 1,
    /// No card, or no such function on it.
    Absent = 2,
    /// The card is there and did not come up.
    Failed = 3,
}

/// A frame to the host service, or from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Open { func: u8, block_log2: u8 },
    Wake,
    Stats,
    SelftestCrash,
    BusGone { epoch: u32 },
}

/// The longest frame.
pub const FRAME_MAX: usize = 8;

impl Frame {
    /// The frame's bytes and their number.
    pub fn encode(&self) -> ([u8; FRAME_MAX], usize) {
        let mut out = [0u8; FRAME_MAX];
        let (op, len) = match *self {
            Self::Open { func, block_log2 } => {
                (out[4], out[5]) = (func, block_log2);
                (OP_OPEN, 6)
            }
            Self::Wake => (OP_WAKE, 4),
            Self::Stats => (OP_STATS, 4),
            Self::SelftestCrash => (OP_SELFTEST_CRASH, 4),
            Self::BusGone { epoch } => {
                out[4..].copy_from_slice(&epoch.to_le_bytes());
                (OP_BUS_GONE, 8)
            }
        };
        out[..4].copy_from_slice(&frame(MAGIC, op));
        (out, len)
    }

    /// A frame's bytes, exactly as long as its op says.
    pub fn parse(raw: &[u8]) -> Result<Self, WireError> {
        match (head(MAGIC, raw)?, &raw[4..]) {
            (OP_OPEN, &[func, block_log2]) => Ok(Self::Open { func, block_log2 }),
            (OP_WAKE, []) => Ok(Self::Wake),
            (OP_STATS, []) => Ok(Self::Stats),
            (OP_SELFTEST_CRASH, []) => Ok(Self::SelftestCrash),
            (OP_BUS_GONE, &[a, b, c, d]) => {
                Ok(Self::BusGone { epoch: u32::from_le_bytes([a, b, c, d]) })
            }
            (OP_OPEN | OP_WAKE | OP_STATS | OP_SELFTEST_CRASH | OP_BUS_GONE, _) => {
                Err(WireError::Length)
            }
            _ => Err(WireError::Op),
        }
    }
}

/// The answer to `op`.
pub const fn answer(op: u8, status: Status) -> [u8; ANSWER_LEN] {
    crate::control::answer(MAGIC, op, status as u8)
}

/// The status of the answer to `op`; `None` in it for a status this version does not know.
pub fn parse_answer(raw: &[u8], op: u8) -> Result<Option<Status>, WireError> {
    Ok(match crate::control::parse_answer(MAGIC, raw, op)? {
        0 => Some(Status::Ok),
        1 => Some(Status::Refused),
        2 => Some(Status::Absent),
        3 => Some(Status::Failed),
        _ => None,
    })
}
