// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! What a request to this process comes to: the host service says that it came back, somebody asks
//! for the counters, the proof harness ends the process. The kernel names the sender, the frame
//! never does.

use nexus_driverkit::netring::control as net;
use nexus_driverkit::sdio::control::Frame;

/// See [`asked`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Nothing,
    /// The counters, and an answer once the chip runs (the frame of every net driver).
    Stats,
    /// The host service started again: what this process holds is served by nobody.
    HostReturned,
    /// The harness ends the process with the chip running (the frame of every net driver).
    Crash,
}

/// Reads `frame` from `sender`; `host` = the SD host service's id, `epoch` = the open object's.
pub fn asked(frame: &[u8], sender: u64, host: u64, epoch: u32) -> Asked {
    if let Ok(Frame::BusGone { epoch: now }) = Frame::parse(frame) {
        // The instance that made the object says it too, at its start. The number only grows.
        let newer = now.wrapping_sub(epoch).cast_signed() > 0;
        return if sender == host && newer { Asked::HostReturned } else { Asked::Nothing };
    }
    match net::parse_request(frame) {
        Ok(net::OP_STATS) => Asked::Stats,
        Ok(net::OP_SELFTEST_CRASH) if net::from_harness(sender) => Asked::Crash,
        _ => Asked::Nothing,
    }
}
