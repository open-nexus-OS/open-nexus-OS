// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The driver's side of the stack's ring: what a burst of the air costs while the stack has no
//! buffer for it, and which number a frame of the stack has.

use std::sync::Arc;

use nexus_driverkit::netring::{object_bytes, StackSide};
use nexus_driverkit::shared_ring::HostMem;
use nexus_wlan::addr::Addr;
use nexus_wlan::receive::WINDOW;
use wlan_driver::port::{Port, Sender, BUFFERS};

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

/// The air, with room for everything.
#[derive(Default)]
struct Air(Vec<Vec<u8>>);

impl Sender for Air {
    fn room(&mut self) -> bool {
        true
    }

    fn send(&mut self, ethernet: &[u8]) {
        self.0.push(ethernet.to_vec());
    }
}

/// The driver's hop lines name a frame by the number the stack gave it: a frame that came back
/// while the link was down has one too, else every later line names another frame.
#[test]
fn a_frame_given_back_keeps_its_number() {
    let ring = Arc::new(HostMem::new(object_bytes(BUFFERS).expect("the ring's size")));
    let mut port = Port::new(Arc::clone(&ring), STATION).expect("the ring");
    let mut stack = StackSide::attach(ring).expect("the stack attaches");
    let mut air = Air::default();
    for _ in 0..2 {
        assert!(stack.tx_send(&[1; 60]).expect("the ring").is_some());
    }
    port.take(&mut air).expect("the ring");
    assert_eq!((air.0.len(), port.stats().resolved()), (0, 2), "no link: both came back");
    port.follow(true, STATION);
    assert!(stack.tx_send(&[2; 60]).expect("the ring").is_some());
    port.take(&mut air).expect("the ring");
    assert_eq!((air.0.len(), port.stats().resolved()), (1, 3), "the stack's third frame");
}
