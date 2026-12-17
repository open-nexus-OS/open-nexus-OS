// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", feature = "os-lite"))]

//! CONTEXT: The ONE i2cd client (RFC-0130, TASK-0138 P2): a service reads (and, inside the
//! device's windows, writes — TASK-0299 P2) bytes of an I2C device
//! named by its tree path (`READ`: the device, an offset, a count) over its declared route to
//! i2cd. One exchange (`nexus_wire::i2c`, the reply matched by nonce, `exchange` — no clock);
//! i2cd checks the caller's `i2c.<class>` with policyd, so this side carries no authority.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the codec is host-tested (`nexus-wire`), i2cd's checks and bus in its host
//!   suites; the exchange by the board (`emacd: mac from eeprom`)

use nexus_service_topology::SlotPair;
use nexus_wire::i2c;

use crate::exchange;

/// Why a read produced no bytes. The device's own answer (`NAK`, `DENY`, `READ_ONLY`, …) is
/// `Status`; the transport's failures are the others. No variant carries a byte read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum I2cError {
    /// The request does not encode (a path longer than the wire carries, a count of 0 or
    /// above `i2c::COUNT_MAX`).
    Encode,
    /// The request could not be sent.
    Send,
    /// i2cd died before it answered.
    NoReply,
    /// i2cd answered with a frame that is not this read's reply.
    Reply,
    /// i2cd answered with this status (not `STATUS_OK`).
    Status(u8),
}

/// `READ` of `out.len()` bytes at `offset` of the device at `path`, over the route whose request
/// SEND is `send_slot` and whose replies arrive on `reply`. On success every byte of `out` is
/// the device's.
pub fn read(
    send_slot: u32,
    reply: SlotPair,
    path: &str,
    offset: u16,
    out: &mut [u8],
    nonce: u32,
) -> Result<(), I2cError> {
    let count = u16::try_from(out.len()).map_err(|_| I2cError::Encode)?;
    let mut req = [0u8; 4 + 4 + 1 + i2c::PATH_MAX + 2 + 2];
    let n = i2c::encode_read_req(&mut req, nonce, path, offset, count).ok_or(I2cError::Encode)?;
    let mut buf = [0u8; i2c::FRAME_MAX];
    let status = exchange::call_matching(send_slot, reply, &req[..n], &mut buf, |rsp| {
        let (status, got_nonce, bytes) = i2c::decode_read_rsp(rsp)?;
        if got_nonce != nonce {
            return None;
        }
        // A short or long answer to an OK is not this read's reply.
        if status == i2c::STATUS_OK && bytes.len() != out.len() {
            return Some(None);
        }
        if status == i2c::STATUS_OK {
            out.copy_from_slice(bytes);
        }
        Some(Some(status))
    })
    .map_err(|e| match e {
        crate::IpcError::Disconnected => I2cError::NoReply,
        _ => I2cError::Send,
    })?;
    match status {
        Some(i2c::STATUS_OK) => Ok(()),
        Some(other) => Err(I2cError::Status(other)),
        None => Err(I2cError::Reply),
    }
}

/// `WRITE` of `bytes` at `offset` of the device at `path` (RFC-0130; i2cd admits it only inside
/// one of the device's windows, for a holder of its class). `Ok` = i2cd reported the bus
/// transfer done; nothing is read back here (the caller reads to verify).
pub fn write(
    send_slot: u32,
    reply: SlotPair,
    path: &str,
    offset: u16,
    bytes: &[u8],
    nonce: u32,
) -> Result<(), I2cError> {
    let mut req = [0u8; 4 + 4 + 1 + i2c::PATH_MAX + 2 + 2 + i2c::COUNT_MAX];
    let n = i2c::encode_write_req(&mut req, nonce, path, offset, bytes).ok_or(I2cError::Encode)?;
    let mut buf = [0u8; i2c::FRAME_MAX];
    let status = exchange::call_matching(send_slot, reply, &req[..n], &mut buf, |rsp| {
        let (status, got_nonce) = i2c::decode_status_rsp(rsp, i2c::OP_WRITE)?;
        (got_nonce == nonce).then_some(Some(status))
    })
    .map_err(|e| match e {
        crate::IpcError::Disconnected => I2cError::NoReply,
        _ => I2cError::Send,
    })?;
    match status {
        Some(i2c::STATUS_OK) => Ok(()),
        Some(other) => Err(I2cError::Status(other)),
        None => Err(I2cError::Reply),
    }
}
