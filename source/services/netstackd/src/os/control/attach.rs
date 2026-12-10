// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the driver's `ATTACH` (RFC-0105 §1 "Control", as built in
//! `source/drivers/net/virtionetd/src/wire.rs`): three frames `['N','D',1,op]` on this
//! service's request endpoint, because a message moves one capability.
//!
//! | op | moved capability | what the stack does |
//! |---|---|---|
//! | 1 `ATTACH` | a clone of the device ring object | bounds its length, maps it, attaches the engine (`stack_state` = attached) |
//! | 2 `NOTIFY` | the driver's reply inbox | answers `['N','D',1,0x82,status,0,0,0]`; status 0 moves the SEND half of `DEVICE_NOTIFY` |
//! | 3 `RING` | the SEND half of the driver's `RING_NOTIFY` | keeps it as the doorbell, sends ONE notify on it |
//! OWNERS: @runtime @drivers
//! STATUS: Experimental
//! API_STABILITY: Unstable (RFC-0105 draft)
//! TEST_COVERAGE: `tests/contract/attach.rs` (`test_reject_attach_from_a_non_driver`, the three frames
//!   against a real device object, a bad object, a re-attach, `SELFTEST: net iface ok`)
//!
//! INVARIANTS:
//! - Authority for all three frames: the kernel's sender id is the service the topology
//!   declares as the Net plane's owner. Anyone else: the moved capability is closed UNMAPPED,
//!   counted, one line (bounded).
//! - The object's length is bounded by the largest device object the contract allows before
//!   it is mapped; its header is checked by the engine (`netring::StackSide::attach`).
//! - The address profile is picked from the MAC the header declares; the MAC the engine then
//!   attached must be the same, or the device is dropped.

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::{object_bytes, MAX_BUFFERS};
use nexus_net_os::store::DeviceObject;

use super::{Incoming, Moved, Outcome, Reply, REPLY_MAX};
use crate::os::address;
use crate::os::state::{Cap, Stack, Sys};

const MAGIC: [u8; 2] = *b"ND";
const VERSION: u8 = 1;
/// The device ring object moves to the stack.
pub const OP_ATTACH: u8 = 1;
/// The driver asks for the stack's notify endpoint.
pub const OP_NOTIFY: u8 = 2;
/// The driver's ring doorbell moves to the stack.
pub const OP_RING: u8 = 3;
const ANSWER: u8 = 0x80;
const STATUS_OK: u8 = 0;
/// No device of this driver is attached (its `ATTACH` was refused or never came).
const STATUS_REFUSED: u8 = 1;

/// Refusal lines per boot (every refusal is counted).
const REFUSAL_LINES: u8 = 4;
/// The device header's words 7 and 8 hold the MAC (`netring`'s header order).
const MAC_AT: usize = 28;
const PAGE: usize = 4096;

/// The op of a driver frame: exactly `['N','D',1,op]`.
pub(super) fn parse(frame: &[u8]) -> Option<u8> {
    match frame {
        [m0, m1, VERSION, op] if [*m0, *m1] == MAGIC && op & ANSWER == 0 => Some(*op),
        _ => None,
    }
}

fn answer(op: u8, status: u8, moved: Moved) -> Reply {
    let mut bytes = [0u8; REPLY_MAX];
    bytes[..8].copy_from_slice(&[MAGIC[0], MAGIC[1], VERSION, op | ANSWER, status, 0, 0, 0]);
    Reply { bytes, len: 8, moved, made: None }
}

impl<K: Sys> Stack<K> {
    /// One frame of the driver's wire.
    pub(super) fn on_device_frame(&mut self, now: u64, request: &Incoming<'_>, op: u8) -> Outcome {
        if self.device.driver == 0 || request.sender != self.device.driver {
            return self.refuse_attach(request.cap, "the sender is not the net plane's driver");
        }
        match (op, request.cap) {
            (OP_ATTACH, Some(cap)) => self.attach_device(now, cap),
            (OP_NOTIFY, Some(_inbox)) => {
                let reply = if self.device.attached {
                    answer(OP_NOTIFY, STATUS_OK, Moved::DeviceNotify)
                } else {
                    answer(OP_NOTIFY, STATUS_REFUSED, Moved::None)
                };
                Outcome { reply: Some(reply), cap_taken: false }
            }
            (OP_RING, Some(doorbell)) if self.device.attached => {
                if let Some(old) = self.device.doorbell.replace(doorbell) {
                    self.sys.close(old);
                }
                // Covers what was published before the doorbell existed (`rx_free`, the state).
                self.sys.notify(doorbell);
                Outcome::taken()
            }
            _ => self.refuse_attach(request.cap, "a frame out of order or without its capability"),
        }
    }

    fn refuse_attach(&mut self, cap: Option<Cap>, why: &str) -> Outcome {
        self.counters.attach_refused = self.counters.attach_refused.wrapping_add(1);
        if self.marks.attach_lines < REFUSAL_LINES {
            self.marks.attach_lines += 1;
            self.sys.line(&alloc::format!("netstackd: attach refused ({why})"));
        }
        match cap {
            Some(cap) => {
                self.sys.close(cap);
                Outcome::taken()
            }
            None => Outcome::none(),
        }
    }

    /// Frame 1: the device object. A second one from the driver replaces the device (its
    /// restart): lent buffers are forgotten, sockets live on.
    fn attach_device(&mut self, now: u64, cap: Cap) -> Outcome {
        // The driver hands over a device: what it attached before is void from here on —
        // its doorbell now, the device itself when this one is refused.
        if let Some(old) = self.device.doorbell.take() {
            self.sys.close(old);
        }
        let had_device = core::mem::take(&mut self.device.attached);
        match self.map_and_attach(now, cap) {
            Ok(()) => {
                self.device.attached = true;
                Outcome::taken()
            }
            Err((left, why)) => {
                if had_device {
                    self.engine.drop_device();
                }
                self.refuse_attach(left, why).took()
            }
        }
    }

    /// `Err` carries the capability if it is still to be closed, and why.
    fn map_and_attach(&mut self, now: u64, cap: Cap) -> Result<(), (Option<Cap>, &'static str)> {
        let largest = object_bytes(MAX_BUFFERS).unwrap_or(0);
        let len = match self.sys.object_len(cap) {
            Some(len) if (PAGE..=largest).contains(&len) => len,
            _ => return Err((Some(cap), "not a device object of a contract size")),
        };
        // `map_device` takes the capability, whatever comes of it.
        let Some(object) = self.sys.map_device(cap, len) else {
            return Err((None, "the device object could not be mapped"));
        };
        let (lo, hi) =
            (object.load32(MAC_AT).to_le_bytes(), object.load32(MAC_AT + 4).to_le_bytes());
        let mac = [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1]];
        if self.engine.attach(DeviceObject::new(object), address::profile_for(mac), now).is_err() {
            return Err((None, "the device header is not a device ring"));
        }
        if self.engine.device().map(|d| d.mac()) != Some(mac) {
            // The header changed between the two reads: the profile would not be this NIC's.
            self.engine.drop_device();
            return Err((None, "the device's address changed during attach"));
        }
        Ok(())
    }
}

impl Outcome {
    /// The capability was consumed on the way to this outcome.
    fn took(mut self) -> Self {
        self.cap_taken = true;
        self
    }
}
