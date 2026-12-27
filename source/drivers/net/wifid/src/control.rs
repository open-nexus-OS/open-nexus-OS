// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The one request this process has beside those of every WiFi driver: the SD host service says
//! that it came back. The kernel names the sender, the frame never does.

use nexus_driverkit::sdio::control::Frame;

/// Reads `frame` from `sender`; `host` = the SD host service's id, `epoch` = the open object's.
/// `None` = it is no word of the host service. `Some(true)`: the service started again, what this
/// process holds is served by nobody.
pub fn host_returned(frame: &[u8], sender: u64, host: u64, epoch: u32) -> Option<bool> {
    let Ok(Frame::BusGone { epoch: now }) = Frame::parse(frame) else { return None };
    // The instance that made the object says it too, at its start. The number only grows.
    let newer = now.wrapping_sub(epoch).cast_signed() > 0;
    Some(sender == host && newer)
}
