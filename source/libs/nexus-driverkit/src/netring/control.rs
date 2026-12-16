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
//!
//! Ops 1..=3 go driver → stack, in this order; op 4 goes to the DRIVER's request endpoint.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: tests/netring_control.rs — round trip and every reject

/// The frame's first two bytes.
pub const MAGIC: [u8; 2] = *b"ND";
/// The control wire's version.
pub const VERSION: u8 = 1;
/// The device ring object moves to the stack.
pub const OP_ATTACH: u8 = 1;
/// The driver asks for the stack's notify endpoint; the answer moves its SEND half.
pub const OP_NOTIFY: u8 = 2;
/// The driver's ring doorbell moves to the stack.
pub const OP_RING: u8 = 3;
/// Asks the driver to print its stats line.
pub const OP_STATS: u8 = 4;
/// Set in the op byte of an answer.
pub const ANSWER: u8 = 0x80;
/// The answer's status: done.
pub const STATUS_OK: u8 = 0;
/// The answer's status: no device of this driver is attached (its `ATTACH` was refused or
/// never came).
pub const STATUS_REFUSED: u8 = 1;
/// A request's bytes.
pub const REQUEST_LEN: usize = 4;
/// An answer's bytes.
pub const ANSWER_LEN: usize = 8;

/// Why a frame is not one of this wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// Not the length the wire fixes.
    Length,
    /// Not `'N','D'`.
    Magic,
    /// A version this code does not speak.
    Version,
    /// An answer to another op, or no answer at all.
    Op,
    /// A reserved byte is not 0.
    Reserved,
}

/// The request frame of `op`.
pub const fn request(op: u8) -> [u8; REQUEST_LEN] {
    [MAGIC[0], MAGIC[1], VERSION, op]
}

/// The answer frame of `op` with `status`.
pub const fn answer(op: u8, status: u8) -> [u8; ANSWER_LEN] {
    [MAGIC[0], MAGIC[1], VERSION, op | ANSWER, status, 0, 0, 0]
}

fn head(frame: &[u8], len: usize) -> Result<u8, WireError> {
    if frame.len() != len {
        return Err(WireError::Length);
    }
    match frame {
        [m0, m1, ..] if [*m0, *m1] != MAGIC => Err(WireError::Magic),
        [_, _, version, ..] if *version != VERSION => Err(WireError::Version),
        [_, _, _, op, ..] => Ok(*op),
        _ => Err(WireError::Length),
    }
}

/// The op of a request frame (exactly [`REQUEST_LEN`] bytes; an answer's op is refused).
pub fn parse_request(frame: &[u8]) -> Result<u8, WireError> {
    let op = head(frame, REQUEST_LEN)?;
    if op & ANSWER != 0 {
        return Err(WireError::Op);
    }
    Ok(op)
}

/// The status of the answer to `op` (exactly [`ANSWER_LEN`] bytes, reserved bytes 0).
pub fn parse_answer(frame: &[u8], op: u8) -> Result<u8, WireError> {
    if head(frame, ANSWER_LEN)? != op | ANSWER {
        return Err(WireError::Op);
    }
    match frame {
        [_, _, _, _, status, 0, 0, 0] => Ok(*status),
        _ => Err(WireError::Reserved),
    }
}
