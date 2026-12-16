// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the driver's `ATTACH` (RFC-0105 §1 "Control"; the frames are
//! `nexus_driverkit::netring::control`): three frames `['N','D',1,op]` on this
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
//! - Authority for all three frames: the kernel's sender id is a service the topology
//!   declares as a Net plane driver, and after the first taken `ATTACH` only that one
//!   (one interface, `MAX_IFACES`). Anyone else: the moved capability is closed UNMAPPED,
//!   counted, one line (bounded).
//! - The object's length is bounded by the largest device object the contract allows before
//!   it is mapped; its header is checked by the engine (`netring::StackSide::attach`).
//! - The address profile is picked from the MAC the header declares; the MAC the engine then
//!   attached must be the same, or the device is dropped.

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::control::{
    self as wire, OP_ATTACH, OP_NOTIFY, OP_RING, STATUS_OK, STATUS_REFUSED,
};
use nexus_driverkit::netring::{object_bytes, MAX_BUFFERS};
use nexus_net_os::store::DeviceObject;

use super::{Incoming, Moved, Outcome, Reply, REPLY_MAX};
use crate::os::address;
use crate::os::state::{Cap, Stack, Sys};

/// Refusal lines per boot (every refusal is counted).
const REFUSAL_LINES: u8 = 4;
/// The device header's words 7 and 8 hold the MAC (`netring`'s header order).
const MAC_AT: usize = 28;
const PAGE: usize = 4096;

/// The op of a driver frame: exactly `['N','D',1,op]`.
pub(super) fn parse(frame: &[u8]) -> Option<u8> {
    wire::parse_request(frame).ok()
}

fn answer(op: u8, status: u8, moved: Moved) -> Reply {
    let mut bytes = [0u8; REPLY_MAX];
    bytes[..wire::ANSWER_LEN].copy_from_slice(&wire::answer(op, status));
    Reply { bytes, len: wire::ANSWER_LEN, moved, made: None }
}

impl<K: Sys> Stack<K> {
    /// One frame of the driver's wire.
    pub(super) fn on_device_frame(&mut self, now: u64, request: &Incoming<'_>, op: u8) -> Outcome {
        if request.sender == 0 || !self.device.drivers.contains(&request.sender) {
            return self.refuse_attach(request.cap, "the sender is not a net plane driver");
        }
        // One interface (`MAX_IFACES`): the driver that attached first owns it; its restart
        // re-attaches, a second driver is beyond the bound.
        if self.device.bound != 0 && request.sender != self.device.bound {
            return self.refuse_attach(request.cap, "another driver holds the interface");
        }
        match (op, request.cap) {
            (OP_ATTACH, Some(cap)) => self.attach_device(now, request.sender, cap),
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
    fn attach_device(&mut self, now: u64, sender: u64, cap: Cap) -> Outcome {
        // The driver hands over a device: what it attached before is void from here on —
        // its doorbell now, the device itself when this one is refused.
        if let Some(old) = self.device.doorbell.take() {
            self.sys.close(old);
        }
        let had_device = core::mem::take(&mut self.device.attached);
        // A new object means the old one's driver is gone (its restart): the unit is parked
        // now, and the new object's first up asks the network again.
        self.iface_gone();
        match self.map_and_attach(now, cap) {
            Ok(()) => {
                self.device.attached = true;
                self.device.bound = sender;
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
        let profile = address::profile_for(mac);
        if self.engine.attach(DeviceObject::new(object), profile, now).is_err() {
            return Err((None, "the device header is not a device ring"));
        }
        if self.engine.device().map(|d| d.mac()) != Some(mac) {
            // The header changed between the two reads: the profile would not be this NIC's.
            self.engine.drop_device();
            return Err((None, "the device's address changed during attach"));
        }
        self.iface_attached(profile);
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
