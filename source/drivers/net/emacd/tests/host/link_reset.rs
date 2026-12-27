// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The MAC's second reset, at the first link up (measured 2026-12-23): a MAC reset before its PHY
//! gave the clock receives and never sends, so it is reset again where the link shows the clock,
//! programmed, and only then the link word says up. No register is read while that reset is held.

use emacd::device::{Fault, Found, RESET_HOLD_NS};
use nexus_driverkit::netring::link_word;

use super::*;

/// The first link up's reset, at its first hold: the PHY negotiated, the link word still down.
fn in_the_link_reset(mac: Rc<Mac>) -> World {
    let (done, now) = reset::run(&mac).expect("the reset completes");
    let mut w = World::start(mac, done, now, &[]);
    let resets = |w: &World| {
        let set = Access::Write(DMA_CONFIG, DMA_CONFIG_SOFT_RESET);
        w.mac.log().iter().filter(|a| **a == set).count()
    };
    w.run_while(|w| resets(w) < 2, 10 * SEC);
    assert_eq!(w.stack.link(), 0, "published before the MAC runs");
    assert!(!w.dev.link_up() && !w.dev.programmed() && !w.dev.running());
    w
}

/// The MAC a dead driver left running is reset before the PHY gives its clock (its reset pulse
/// comes first), which leaves the transmitter dead (board 2026-12-23: received 1694 frames, sent
/// none, through a cable flap too). The first link up resets it once more: frames leave.
#[test]
fn a_restarted_driver_sends_after_a_reset_without_the_phys_clock() {
    let mac = reset::board_mac(Line::Level, Some(0));
    mac.left_running(0x4000_0000, 0x4000_4000);
    let (done, now) = reset::run(&mac).expect("the reset completes");
    let mut w = World::start(mac, done, now, &[]);
    w.run_while(|w| !w.dev.link_up(), 10 * SEC);
    w.send(&frame(1));
    w.settle();
    assert_eq!((w.wire(), w.stats().tx), (1, 1), "a frame the stack queued never left");
    w.arrive(2);
    assert_eq!(w.got.len(), 1);
    // The model's own claim: the same MAC programmed without a second reset sends nothing.
    w.mac.m.borrow_mut().dma.as_mut().expect("runs").tx_dead = true;
    w.send(&frame(3));
    w.settle();
    assert_eq!((w.wire(), w.dev.rings().tx_in_flight()), (1, 1));
}

/// While the first link up's reset is held the stack rings, lends and queues: the driver answers
/// its rings and reads no register (the model's bus fails the test on one, the board stops), and
/// it parks instead of spinning until the hold ends.
#[test]
fn nothing_is_read_while_the_link_reset_is_held() {
    let mut w = in_the_link_reset(reset::board_mac(Line::Level, Some(0)));
    let reads = |w: &World| w.mac.log().iter().filter(|a| matches!(a, Access::Read(..))).count();
    let (before, passes) = (reads(&w), w.passes.len());
    w.send(&frame(1));
    w.settle();
    assert_eq!(reads(&w), before);
    assert_eq!(w.passes.len(), passes + 1, "one doorbell, one pass");
    assert_eq!(w.stats().drops.tx_unsent, 1, "the link is not up yet");
    w.run_while(|w| !w.dev.link_up(), 2 * RESET_HOLD_NS);
    assert!(w.dev.programmed() && w.mac.dma_running());
    assert_eq!(w.stack.link(), link_word(1, Speed::Mbit1000.mbit()));
    w.send(&frame(2));
    w.settle();
    assert_eq!(w.wire(), 1);
}

/// Only the first link up resets the MAC: a cable flap keeps its rings and what is in them.
#[test]
fn a_cable_flap_does_not_reset_the_mac() {
    let mut w = World::up(Line::Level);
    let before = w.mac.log_len();
    w.cable(false);
    w.run_while(|w| w.dev.link_up(), SILENCE_NS + SEC);
    w.cable(true);
    w.run_while(|w| !w.dev.link_up(), 5 * SEC);
    assert!(!w.mac.log()[before..].iter().any(|a| matches!(a, Access::Write(DMA_CONFIG, _))));
    w.send(&frame(1));
    w.settle();
    assert_eq!(w.wire(), 1);
    w.filter();
}

/// A reset at the first link up that never reads complete closes the device: the stack never
/// hears of a link, no ring base is written.
#[test]
fn test_reject_a_link_reset_that_never_completes() {
    let mut w = in_the_link_reset(reset::board_mac(Line::Level, Some(0)));
    w.mac.hold_the_reset();
    let fault = loop {
        w.now = w.dev.next_deadline().expect("a deadline");
        let wake = Wake { deadline: true, ..Wake::default() };
        if let Err(fault) = w.dev.pass(w.now, wake, |_| {}) {
            break fault;
        }
    };
    let left = Found { running: false, current: false, bases: false };
    assert_eq!(fault, Fault::Reset { held: true, left });
    assert!(w.dev.closed() && !w.dev.programmed() && w.dev.next_deadline().is_none());
    assert_eq!((w.stack.link(), w.mac.word(TX_RING_BASE)), (0, 0));
}

/// A device closed while the reset is held leaves the bit clear: the next driver may read.
#[test]
fn a_device_closed_in_the_link_reset_is_released() {
    let mut w = in_the_link_reset(reset::board_mac(Line::Level, Some(0)));
    w.dev.close();
    assert_eq!(w.mac.log().last(), Some(&Access::Write(DMA_CONFIG, 0)));
    assert!(!w.dev.running() && w.dev.next_deadline().is_none());
}
