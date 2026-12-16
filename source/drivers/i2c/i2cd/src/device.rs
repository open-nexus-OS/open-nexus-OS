// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a device as the tree names it, and the order of i2cd's checks before the first bus
//! cycle (RFC-0130 Authority): the path must be an enabled device node whose parent is an
//! enabled controller i2cd binds (`NOT_FOUND`); the caller must hold `i2c.<class>` for the
//! node's class (`DENY`, asked of policyd by the OS half — here the answer is an argument); a
//! node marked `read-only` refuses every write, from everyone (`READ_ONLY`); the offset and
//! count must lie inside the device (`MALFORMED`). Only then is a `Transfer` spelled, in the
//! device's access method (its compatible: an EEPROM's offset width and size).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/device.rs (`test_reject_i2c_path_not_a_device`,
//!   `test_reject_i2c_without_capability`, `test_reject_i2c_write_to_read_only_device`)

use nexus_fdt::{Fdt, Node};
use nexus_wire::i2c::{Request, STATUS_DENY, STATUS_MALFORMED, STATUS_NOT_FOUND, STATUS_READ_ONLY};

use crate::controller::{Transfer, OFFSET_BYTES_MAX};

/// The controllers i2cd binds: the topology's list, the one init grants windows by.
pub const CONTROLLERS: &[&str] = nexus_service_topology::slots::i2cd::COMPATIBLES;

/// A device class: the suffix of the `i2c.<class>` capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Eeprom,
}

impl Class {
    /// The capability a caller must hold, as bytes.
    pub const fn capability(self) -> &'static [u8] {
        match self {
            Class::Eeprom => b"i2c.eeprom",
        }
    }
}

/// How a device's offsets become bytes on the bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub class: Class,
    /// Offset bytes sent before the data.
    pub offset_bytes: u8,
    /// The device's size in bytes (offset + count must stay inside).
    pub size: u32,
}

/// The device compatibles i2cd knows and their access methods (the tree's data; a vendor
/// string is a compatible).
const DEVICES: &[(&str, Access)] =
    &[("atmel,24c02", Access { class: Class::Eeprom, offset_bytes: 1, size: 256 })];

/// A resolved device.
#[derive(Clone, Copy)]
pub struct Device<'a> {
    pub node: Node<'a>,
    /// The controller node (the device's parent).
    pub controller: Node<'a>,
    pub addr: u8,
    pub access: Access,
    pub read_only: bool,
}

/// The device at `path`, or `STATUS_NOT_FOUND`.
pub fn resolve<'a>(fdt: &Fdt<'a>, path: &str) -> Result<Device<'a>, u8> {
    let node = fdt.node_at_path(path).ok_or(STATUS_NOT_FOUND)?;
    let controller = node.parent().ok_or(STATUS_NOT_FOUND)?;
    let bound = CONTROLLERS.iter().any(|c| controller.is_compatible(c));
    if !bound || !controller.is_enabled() || !node.is_enabled() {
        return Err(STATUS_NOT_FOUND);
    }
    let access = node
        .compatible()
        .find_map(|c| DEVICES.iter().find(|(name, _)| *name == c).map(|(_, a)| *a))
        .ok_or(STATUS_NOT_FOUND)?;
    let addr = match node.prop_u32("reg") {
        Some(a) if a <= 0x7f => a as u8,
        _ => return Err(STATUS_NOT_FOUND),
    };
    Ok(Device { node, controller, addr, access, read_only: node.prop("read-only").is_some() })
}

/// Every check before the first bus cycle, in the contract's order; `allowed` is policyd's
/// answer for the device's class capability. The transfer to run, or the status to answer.
pub fn admit(device: &Device<'_>, request: &Request<'_>, allowed: bool) -> Result<Transfer, u8> {
    if !allowed {
        return Err(STATUS_DENY);
    }
    let (offset, count, read) = match *request {
        Request::Read { offset, count, .. } => (offset, count, true),
        Request::Write { offset, bytes, .. } => {
            if device.read_only {
                return Err(STATUS_READ_ONLY);
            }
            (offset, bytes.len() as u16, false)
        }
    };
    let end = u32::from(offset) + u32::from(count);
    if count == 0 || end > device.access.size {
        return Err(STATUS_MALFORMED);
    }
    let mut bytes = [0u8; OFFSET_BYTES_MAX];
    let width = usize::from(device.access.offset_bytes).min(OFFSET_BYTES_MAX);
    let be = offset.to_be_bytes();
    bytes[..width].copy_from_slice(&be[OFFSET_BYTES_MAX - width..]);
    Ok(Transfer { addr: device.addr, offset: bytes, offset_len: width as u8, read, count })
}

/// The enabled controllers i2cd binds in `fdt`, in tree order.
pub fn controllers<'a>(fdt: &Fdt<'a>) -> impl Iterator<Item = Node<'a>> + 'a {
    fdt.find_compatible(CONTROLLERS).filter(|n| n.is_enabled())
}
