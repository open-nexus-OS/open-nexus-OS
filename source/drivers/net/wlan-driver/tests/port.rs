// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The driver's side of the stack's ring: what a burst of the air costs while the stack has no
//! buffer for it.

use std::sync::Arc;

use nexus_driverkit::netring::object_bytes;
use nexus_driverkit::shared_ring::HostMem;
use nexus_wlan::addr::Addr;
use nexus_wlan::receive::WINDOW;
use wlan_driver::port::{Port, BUFFERS};

const STATION: Addr = Addr([2, 0, 0, 0, 0, 1]);

fn port() -> Port<Arc<HostMem>> {
    let ring = Arc::new(HostMem::new(object_bytes(BUFFERS).expect("the ring's size")));
    let mut port = Port::new(ring, STATION).expect("the ring");
    assert_eq!(port.follow(true, STATION), Some(true));
    port
}

/// A frame that was missing comes, a whole window is let go at once, and the next pieces of the air
/// are there before the stack has given a buffer: none is lost.
#[test]
fn a_burst_waits_for_the_stack() {
    let mut port = port();
    for _ in 0..4 * WINDOW {
        port.deliver(vec![0; 1514]);
    }
    assert!(!port.give().expect("the ring"), "the stack gave no buffer");
    assert_eq!(port.stats().drop_nobuf, 0);
}

/// A stack that takes nothing costs this process a bounded number of frames.
#[test]
fn test_reject_a_frame_past_what_may_wait() {
    let mut port = port();
    for _ in 0..4 * WINDOW + 7 {
        port.deliver(vec![0; 60]);
    }
    assert_eq!(port.stats().drop_nobuf, 7);
    // A link that goes takes what waited with it.
    assert_eq!(port.follow(false, STATION), Some(false));
    port.follow(true, STATION);
    port.deliver(vec![0; 60]);
    assert_eq!(port.stats().drop_nobuf, 7);
}
