// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Requests: the kernel's sender decides, never the frame.

use nexus_driverkit::netring::control as net;
use nexus_driverkit::sdio::control::Frame;
use wifid::control::{asked, Asked};

const HOST: u64 = 0x1111;
const OTHER: u64 = 0x2222;

fn gone(epoch: u32) -> Vec<u8> {
    let (frame, len) = Frame::BusGone { epoch }.encode();
    frame[..len].to_vec()
}

#[test]
fn a_newer_epoch_of_the_host_ends_the_driver() {
    assert_eq!(asked(&gone(8), HOST, HOST, 7), Asked::HostReturned);
    // The number goes around.
    assert_eq!(asked(&gone(1), HOST, HOST, u32::MAX), Asked::HostReturned);
}

/// The instance that made the object announces itself too, and an older one's word may still lie
/// in the queue.
#[test]
fn the_objects_own_epoch_and_an_older_one_are_no_news() {
    assert_eq!(asked(&gone(7), HOST, HOST, 7), Asked::Nothing);
    assert_eq!(asked(&gone(6), HOST, HOST, 7), Asked::Nothing);
}

#[test]
fn test_reject_bus_gone_from_another_sender() {
    assert_eq!(asked(&gone(8), OTHER, HOST, 7), Asked::Nothing);
}

#[test]
fn test_reject_crash_from_a_sender_that_is_not_the_harness() {
    let crash = net::request(net::OP_SELFTEST_CRASH);
    assert_eq!(asked(&crash, OTHER, HOST, 7), Asked::Nothing);
    assert_eq!(asked(&crash, HOST, HOST, 7), Asked::Nothing);
    let harness = nexus_abi::service_id_from_name(b"selftest-client");
    assert_eq!(asked(&crash, harness, HOST, 7), Asked::Crash);
}

#[test]
fn anybody_may_ask_for_the_counters() {
    assert_eq!(asked(&net::request(net::OP_STATS), OTHER, HOST, 7), Asked::Stats);
}

#[test]
fn test_reject_frames_that_are_none() {
    for frame in [&[][..], &[0], b"SB", &[0xFF; 64], &gone(8)[..7]] {
        assert_eq!(asked(frame, HOST, HOST, 7), Asked::Nothing);
    }
}
