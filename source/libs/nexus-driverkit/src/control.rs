// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: What the control frames of every driver's wire have in common: two bytes of magic, a
//! version, an op, and an answer of eight bytes. The network device ring (`'N','D'`, RFC-0105) and
//! the SDIO transport (`'S','B'`, RFC-0135) are such wires; each names its own ops.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! TEST_COVERAGE: through both wires: `tests/netring_control.rs`, `sdio/tests/control.rs`

/// The version both wires speak.
pub const VERSION: u8 = 1;
/// Set in the op byte of an answer.
pub const ANSWER: u8 = 0x80;
/// The bytes in front of a frame's arguments.
pub const HEAD_LEN: usize = 4;
/// An answer's bytes.
pub const ANSWER_LEN: usize = 8;
/// The exit code of a driver that the proof harness asked to end.
pub const CRASH_EXIT: i32 = 101;

/// Why a frame is not one of the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// Not the length the wire fixes.
    Length,
    /// Not the wire's first two bytes.
    Magic,
    /// A version this code does not speak.
    Version,
    /// An op the wire does not have here, or an answer to another one.
    Op,
    /// A reserved byte is not 0.
    Reserved,
}

/// Whether the kernel attributes a request to the proof harness: its service id, or the alias
/// the kernel gives it at bring-up (the rule execd and pinched use). An image without the harness
/// has no process with either, and no route to a driver but the harness's.
pub fn from_harness(sender_service_id: u64) -> bool {
    const BRING_UP_ALIAS: u64 = 0x68c1_66c3_7bcd_7154;
    sender_service_id == BRING_UP_ALIAS
        || sender_service_id == nexus_abi::service_id_from_name(b"selftest-client")
}

/// The first bytes of `op`'s frame.
pub const fn request(magic: [u8; 2], op: u8) -> [u8; HEAD_LEN] {
    [magic[0], magic[1], VERSION, op]
}

/// The answer to `op` with `status`.
pub const fn answer(magic: [u8; 2], op: u8, status: u8) -> [u8; ANSWER_LEN] {
    [magic[0], magic[1], VERSION, op | ANSWER, status, 0, 0, 0]
}

/// The op of a frame of at least [`HEAD_LEN`] bytes.
pub fn head(magic: [u8; 2], frame: &[u8]) -> Result<u8, WireError> {
    match frame {
        [m0, m1, ..] if [*m0, *m1] != magic => Err(WireError::Magic),
        [_, _, version, ..] if *version != VERSION => Err(WireError::Version),
        [_, _, _, op, ..] => Ok(*op),
        _ => Err(WireError::Length),
    }
}

/// The status of the answer to `op` (exactly [`ANSWER_LEN`] bytes, reserved bytes 0).
pub fn parse_answer(magic: [u8; 2], frame: &[u8], op: u8) -> Result<u8, WireError> {
    if frame.len() != ANSWER_LEN {
        return Err(WireError::Length);
    }
    if head(magic, frame)? != op | ANSWER {
        return Err(WireError::Op);
    }
    match frame {
        [_, _, _, _, status, 0, 0, 0] => Ok(*status),
        _ => Err(WireError::Reserved),
    }
}
