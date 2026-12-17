// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a device as the tree names it, and the order of i2cd's checks before the first bus
//! cycle (RFC-0130 Authority): the path must be an enabled device node whose parent is an
//! enabled controller i2cd binds, or an enabled FUNCTION child of an enabled chip on such a
//! controller (`NOT_FOUND`; the chip itself is never a device); the caller must hold
//! `i2c.<class>` for the node's class — a function's own, never the chip's (`DENY`, asked of
//! policyd by the OS half — here the answer is an argument); a node marked `read-only` refuses
//! every write, from everyone (`READ_ONLY`); the offset range must lie inside ONE register
//! window of the device or function (`MALFORMED`). Only then is a `Transfer` spelled, in the
//! access method of its compatible (offset width, windows).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2; function children and windows since TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/device.rs (`test_reject_i2c_path_not_a_device`,
//!   `test_reject_i2c_without_capability`, `test_reject_i2c_write_to_read_only_device`,
//!   `test_reject_i2c_function_outside_window`, `test_reject_i2c_function_chip_disabled`,
//!   `test_reject_i2c_chip_node_is_not_a_device`, `test_reject_i2c_rtc_without_capability`)

use nexus_fdt::{Fdt, Node};
use nexus_wire::i2c::{Request, STATUS_DENY, STATUS_MALFORMED, STATUS_NOT_FOUND, STATUS_READ_ONLY};

use crate::controller::{Transfer, OFFSET_BYTES_MAX};

/// The controllers i2cd binds: the topology's list, the one init grants windows by.
pub const CONTROLLERS: &[&str] = nexus_service_topology::slots::i2cd::COMPATIBLES;

/// A device class: the suffix of the `i2c.<class>` capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Eeprom,
    /// The RTC function of a power chip: its time and control registers, nothing else.
    Rtc,
}

impl Class {
    /// The capability a caller must hold, as bytes.
    pub const fn capability(self) -> &'static [u8] {
        match self {
            Class::Eeprom => b"i2c.eeprom",
            Class::Rtc => b"i2c.rtc",
        }
    }
}

/// A register window `(first, count)`: the offsets `first..first + count`.
pub type Window = (u16, u16);

/// How a device's offsets become bytes on the bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub class: Class,
    /// Offset bytes sent before the data.
    pub offset_bytes: u8,
    /// The only offset ranges a transfer may touch; one transfer lies inside ONE of them.
    pub windows: &'static [Window],
}

const EEPROM: Access = Access { class: Class::Eeprom, offset_bytes: 1, windows: &[(0, 256)] };

/// `pmic_rtc::WINDOWS` in i2cd's width (the chip crate's table is the source, not a copy).
const RTC_WINDOWS: [Window; pmic_rtc::WINDOWS.len()] = widen(pmic_rtc::WINDOWS);

const fn widen<const N: usize>(windows: &[(u8, u8)]) -> [Window; N] {
    let mut out = [(0, 0); N];
    let mut i = 0;
    while i < N {
        out[i] = (windows[i].0 as u16, windows[i].1 as u16);
        i += 1;
    }
    out
}

const RTC: Access = Access { class: Class::Rtc, offset_bytes: 1, windows: &RTC_WINDOWS };

/// The device compatibles i2cd knows (a node on a controller) and their access methods (the
/// tree's data; a vendor string is a compatible).
const DEVICES: &[(&[&str], Access)] = &[(&["atmel,24c02"], EEPROM)];

/// The function compatibles i2cd knows (a node under a chip on a controller). A chip's
/// compatible is in neither table: the chip is reached only through its functions.
const FUNCTIONS: &[(&[&str], Access)] = &[(pmic_rtc::COMPATIBLES, RTC)];

/// A resolved device.
#[derive(Clone, Copy)]
pub struct Device<'a> {
    /// The device node, or the function node.
    pub node: Node<'a>,
    /// The controller node (the device's parent; a function's chip's parent).
    pub controller: Node<'a>,
    /// The 7-bit address (a function's: its chip's).
    pub addr: u8,
    pub access: Access,
    pub read_only: bool,
}

fn bound(node: &Node<'_>) -> bool {
    CONTROLLERS.iter().any(|c| node.is_compatible(c))
}

fn access_in(node: &Node<'_>, table: &[(&[&str], Access)]) -> Result<Access, u8> {
    node.compatible()
        .find_map(|c| table.iter().find(|(names, _)| names.contains(&c)).map(|(_, a)| *a))
        .ok_or(STATUS_NOT_FOUND)
}

fn address(node: &Node<'_>) -> Result<u8, u8> {
    match node.prop_u32("reg") {
        Some(a) if a <= 0x7f => Ok(a as u8),
        _ => Err(STATUS_NOT_FOUND),
    }
}

/// The device or function at `path`, or `STATUS_NOT_FOUND`.
pub fn resolve<'a>(fdt: &Fdt<'a>, path: &str) -> Result<Device<'a>, u8> {
    let node = fdt.node_at_path(path).ok_or(STATUS_NOT_FOUND)?;
    let parent = node.parent().ok_or(STATUS_NOT_FOUND)?;
    if !node.is_enabled() || !parent.is_enabled() {
        return Err(STATUS_NOT_FOUND);
    }
    let read_only = node.prop("read-only").is_some();
    if bound(&parent) {
        let access = access_in(&node, DEVICES)?;
        let addr = address(&node)?;
        return Ok(Device { node, controller: parent, addr, access, read_only });
    }
    // A function child: the parent is the chip, the chip's parent the controller.
    let chip = parent;
    let controller = chip.parent().ok_or(STATUS_NOT_FOUND)?;
    if !bound(&controller) || !controller.is_enabled() {
        return Err(STATUS_NOT_FOUND);
    }
    let access = access_in(&node, FUNCTIONS)?;
    let addr = address(&chip)?;
    let read_only = read_only || chip.prop("read-only").is_some();
    Ok(Device { node, controller, addr, access, read_only })
}

/// `[first, end)` inside ONE window (u32: no sum overflows).
fn inside(windows: &[Window], first: u32, end: u32) -> bool {
    windows.iter().any(|&(f, n)| {
        let f = u32::from(f);
        f <= first && end <= f + u32::from(n)
    })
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
            (offset, u16::try_from(bytes.len()).map_err(|_| STATUS_MALFORMED)?, false)
        }
    };
    let first = u32::from(offset);
    let end = first + u32::from(count);
    if count == 0 || !inside(device.access.windows, first, end) {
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
