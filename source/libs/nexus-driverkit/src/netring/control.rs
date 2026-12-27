// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The control frames between a network driver and the stack (RFC-0105 §1,
//! "Control"; one module for every net driver and for netstackd, amendment 2026-12-14):
//! `['N','D',1,op]`, an answer `['N','D',1,op|0x80,status,0,0,0]`. A message moves ONE
//! capability, so handing over the device takes three frames:
//!
//! | op | frame | moved capability | answer |
//! |---|---|---|---|
//! | 1 `ATTACH` | `4E 44 01 01` | a clone of the device ring object | none: the stack writes `stack_state` |
//! | 2 `NOTIFY` | `4E 44 01 02` | the driver's reply inbox (a call) | `4E 44 01 82 st 00 00 00` + the SEND half of the stack's `DEVICE_NOTIFY` (`st` = 0), no capability otherwise |
//! | 3 `RING`   | `4E 44 01 03` | the SEND half of the driver's `RING_NOTIFY` | none: the stack sends one notify on it |
//! | 4 `STATS`  | `4E 44 01 04` | a reply inbox, or none | `4E 44 01 84 00 00 00 00` when one moved; the driver prints its stats line |
//! | 5 `SELFTEST_CRASH` | `4E 44 01 05` | none | none: the driver ends at once, its device left as it runs (RFC-0134) |
//! | 6 `DESK`   | `4E 44 01 06` | the SEND half of the driver's own request endpoint | none: the stack keeps it and introduces the driver to the surfaces (RFC-0136) |
//!
//! Ops 1..=3 go driver → stack, in this order, and a radio's driver sends op 6 after them; ops 4 and
//! 5 go to the DRIVER's request endpoint and are the proof harness's alone ([`from_harness`]): a
//! surface holds that endpoint too. At op 5 a driver ends itself and touches no register before it
//! does, so the device goes on as it does when a driver faults.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: tests/netring_control.rs — round trip and every reject

use crate::control as wire;
pub use crate::control::{from_harness, WireError, ANSWER, ANSWER_LEN, CRASH_EXIT, VERSION};

/// The frame's first two bytes.
pub const MAGIC: [u8; 2] = *b"ND";
/// The device ring object moves to the stack.
pub const OP_ATTACH: u8 = 1;
/// The driver asks for the stack's notify endpoint; the answer moves its SEND half.
pub const OP_NOTIFY: u8 = 2;
/// The driver's ring doorbell moves to the stack.
pub const OP_RING: u8 = 3;
/// Asks the driver to print its stats line; honoured only [`from_harness`].
pub const OP_STATS: u8 = 4;
/// Ends the driver with its device running; honoured only [`from_harness`].
pub const OP_SELFTEST_CRASH: u8 = 5;
/// A radio's driver moves the SEND half of its own request endpoint to the stack.
pub const OP_DESK: u8 = 6;
/// The answer's status: done.
pub const STATUS_OK: u8 = 0;
/// The answer's status: no device of this driver is attached (its `ATTACH` was refused or
/// never came).
pub const STATUS_REFUSED: u8 = 1;
/// A request's bytes: no op of this wire has arguments.
pub const REQUEST_LEN: usize = wire::HEAD_LEN;

/// The request frame of `op`.
pub const fn request(op: u8) -> [u8; REQUEST_LEN] {
    wire::request(MAGIC, op)
}

/// The answer frame of `op` with `status`.
pub const fn answer(op: u8, status: u8) -> [u8; ANSWER_LEN] {
    wire::answer(MAGIC, op, status)
}

/// The op of a request frame (exactly [`REQUEST_LEN`] bytes; an answer's op is refused).
pub fn parse_request(frame: &[u8]) -> Result<u8, WireError> {
    if frame.len() != REQUEST_LEN {
        return Err(WireError::Length);
    }
    let op = wire::head(MAGIC, frame)?;
    if op & ANSWER != 0 {
        return Err(WireError::Op);
    }
    Ok(op)
}

/// The status of the answer to `op` (exactly [`ANSWER_LEN`] bytes, reserved bytes 0).
pub fn parse_answer(frame: &[u8], op: u8) -> Result<u8, WireError> {
    wire::parse_answer(MAGIC, frame, op)
}
