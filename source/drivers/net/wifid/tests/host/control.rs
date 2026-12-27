// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The host service's word: the kernel's sender decides, never the frame.

use nexus_driverkit::netring::control as net;
use nexus_driverkit::sdio::control::Frame;
use wifid::control::host_returned;

const HOST: u64 = 0x1111;
const OTHER: u64 = 0x2222;

fn gone(epoch: u32) -> Vec<u8> {
    let (frame, len) = Frame::BusGone { epoch }.encode();
    frame[..len].to_vec()
}

#[test]
fn a_newer_epoch_of_the_host_ends_the_driver() {
    assert_eq!(host_returned(&gone(8), HOST, HOST, 7), Some(true));
    // The number goes around.
    assert_eq!(host_returned(&gone(1), HOST, HOST, u32::MAX), Some(true));
}

/// The instance that made the object announces itself too, and an older one's word may still lie
/// in the queue.
#[test]
fn the_objects_own_epoch_and_an_older_one_are_no_news() {
    assert_eq!(host_returned(&gone(7), HOST, HOST, 7), Some(false));
    assert_eq!(host_returned(&gone(6), HOST, HOST, 7), Some(false));
}

#[test]
fn test_reject_bus_gone_from_another_sender() {
    assert_eq!(host_returned(&gone(8), OTHER, HOST, 7), Some(false));
}

#[test]
fn test_reject_frames_that_are_none() {
    let crash = net::request(net::OP_SELFTEST_CRASH);
    for frame in [&[][..], &[0], b"SB", &[0xFF; 64], &gone(8)[..7], &crash] {
        assert_eq!(host_returned(frame, HOST, HOST, 7), None);
    }
}
