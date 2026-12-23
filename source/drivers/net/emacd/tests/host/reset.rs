// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The MAC's reset before anything is named to it (RFC-0134): what a previous owner left is
//! stopped, no ring exists until the reset was read back complete, a dead driver's ring bases are
//! cleared after it, and a reset that never completes, that the DMA side did not see, or a base
//! that does not clear yields no proof to claim the MAC with.

use emacd::device::{Reset, Step, RESET_CHECKS};
use emacd::regs::{DMA_CONFIG_RUN, MAC_RX_CONTROL, TX_CURRENT_DESC};

use super::*;
use crate::model::Machine;

/// The board's MAC, its PHY at address 1 with the cable in, no driver yet.
pub(super) fn board_mac(line: Line, reset_reads: Option<u32>) -> Rc<Mac> {
    let mut phy = ModelPhy::board(1);
    phy.negotiate_reads = 0;
    let m = Machine::new(7, Chaos::default());
    Rc::new(Mac::new(Model::new(phy), m, line, reset_reads))
}

/// Runs the reset from 0, from hold to hold: its proof and when it was made, or what the last
/// read showed.
pub(super) fn run(mac: &Rc<Mac>) -> Result<(ResetDone<MacBus>, u64), (bool, Found, u64)> {
    let mut reset = Reset::begin(MacBus(mac.clone()), 0);
    loop {
        let now = reset.deadline();
        reset = match reset.step(now) {
            Step::Waiting(next) | Step::Found(next, _) => next,
            Step::Complete(done) => return Ok((done, now)),
            Step::NeverCleared { held, left } => return Err((held, left, now)),
        };
        assert!(!mac.dma_running(), "the engine runs during the reset");
    }
}

/// The registers and what the first due step found there.
fn found(mac: &Rc<Mac>) -> Found {
    let reset = Reset::begin(MacBus(mac.clone()), 0);
    assert_eq!(mac.log(), [Access::Write(DMA_CONFIG, DMA_CONFIG_RUN)], "a write, no read");
    let now = reset.deadline();
    assert_eq!(now, RESET_HOLD_NS);
    match reset.step(now) {
        Step::Found(_, found) => found,
        _ => panic!("the first due step says what was left"),
    }
}

#[test]
fn test_start_makes_no_memory_before_the_reset_completed() {
    // The reset bit reads set twice more after the holds; a previous owner's engine runs. The
    // rings cannot exist earlier: `World::start` takes the proof.
    let mac = board_mac(Line::Level, Some(2));
    mac.left_running(0x4000_0000, 0x4000_4000);
    let (done, now) = run(&mac).expect("the reset completes");
    assert_eq!(now, (3 + 2) * RESET_HOLD_NS, "three holds, then three reads one hold apart");
    let observed = mac.log_len();
    assert!(!mac.log().iter().any(dma_visible), "a DMA-visible write before the reset");

    // The stack lends and queues two frames between the claim and the start.
    let mut w = World::start(mac, done, now, &[frame(1), frame(2)]);
    // Both frames went back unsent (no link yet), and the MAC still names no memory.
    w.settle();
    assert_eq!(w.stats().drops.tx_unsent, 2);
    assert!(!w.mac.log().iter().any(dma_visible), "a DMA-visible write before the link");
    // The first link up names the rings to it.
    w.run_while(|w| !w.dev.link_up(), 10 * SEC);
    let log = w.mac.log();
    let named = |a: &Access| matches!(a, Access::Write(TX_RING_BASE, base) if *base != 0);
    assert!(log[observed..].iter().any(named));
    assert!(w.dev.rings().rx_armed() >= 1020 && w.mac.dma_running());
    assert_eq!(w.wire(), 0);
}

#[test]
fn the_state_a_dead_driver_left_is_read_before_it_is_stopped() {
    for left in [false, true] {
        let mac = board_mac(Line::Level, Some(0));
        if left {
            mac.left_running(0x4000_0000, 0x4000_4000);
        }
        assert_eq!(found(&mac), Found { running: left, current: left, bases: left });
        let log = mac.log();
        let first = 1 + log[1..].iter().position(|a| matches!(a, Access::Write(..))).expect("one");
        assert!(log[first..].iter().all(|a| matches!(a, Access::Write(..))), "read after it");
        assert_eq!(log.len() - first, 5, "the stopping words and the reset bit");
        assert!(log[first..].contains(&Access::Write(MAC_RX_CONTROL, 0)));
    }
}

#[test]
fn test_reject_reset_that_never_completes() {
    let mac = board_mac(Line::Level, None);
    mac.left_running(0x4000_0000, 0x4000_4000);
    let refused = run(&mac).err().expect("no proof");
    let now = (2 + u64::from(RESET_CHECKS)) * RESET_HOLD_NS;
    assert_eq!(refused, (true, Found { running: false, current: false, bases: true }, now));
    let log = mac.log();
    let cleared = |a: &Access| matches!(a, Access::Write(TX_RING_BASE | RX_RING_BASE, _));
    assert!(!log.iter().any(cleared), "a base written before the reset was seen");
    assert!(!log.iter().any(dma_visible), "a DMA-visible write without a completed reset");
    let reads = log.iter().filter(|a| matches!(a, Access::Read(DMA_CONFIG, _))).count();
    assert_eq!(reads, RESET_CHECKS as usize);
}

/// The reset leaves the ring bases (measured on the stock system, 2026-12-22): they are a dead
/// driver's addresses, so they are cleared once the reset was seen, and only then is it proven.
#[test]
fn a_dead_drivers_ring_bases_are_cleared() {
    let mac = board_mac(Line::Level, Some(0));
    mac.left_running(0x4000_0000, 0x4000_4000);
    run(&mac).expect("the reset completes");
    assert_eq!((mac.word(TX_RING_BASE), mac.word(RX_RING_BASE)), (0, 0));
    let log = mac.log();
    let at = |access| log.iter().rposition(|a| *a == access).expect("logged");
    let cleared = at(Access::Write(TX_RING_BASE, 0)).max(at(Access::Write(RX_RING_BASE, 0)));
    assert!(at(Access::Read(TX_CURRENT_DESC, 0)) > at(Access::Write(DMA_CONFIG, 0)));
    assert!(
        at(Access::Read(TX_RING_BASE, 0)) > cleared && at(Access::Read(RX_RING_BASE, 0)) > cleared
    );
}

/// The reset bit alone is this driver reading its own write: a current descriptor that outlived
/// the reset says that the DMA side was not reset. Its bases are not touched then.
#[test]
fn test_reject_a_reset_the_dma_side_did_not_see() {
    let mac = board_mac(Line::Level, Some(0));
    mac.deafen_the_reset();
    mac.left_running(0x4000_0000, 0x4000_4000);
    let (held, left, _) = run(&mac).err().expect("no proof");
    assert_eq!((held, left), (false, Found { running: false, current: true, bases: true }));
    assert_eq!(mac.word(TX_RING_BASE), 0x4000_0000);
}

/// A base that does not take the 0 is still a dead driver's address: no proof.
#[test]
fn test_reject_a_ring_base_that_does_not_clear() {
    let mac = board_mac(Line::Level, Some(0));
    mac.stick_the_bases();
    mac.left_running(0x4000_0000, 0x4000_4000);
    let (held, left, _) = run(&mac).err().expect("no proof");
    assert_eq!((held, left), (false, Found { running: false, current: false, bases: true }));
}

/// A driver that died with the reset bit set: its successor clears the bit before it reads one
/// register (the model's bus, like the board's, answers no read until then).
#[test]
fn a_mac_left_in_reset_is_released_before_it_is_read() {
    let mac = board_mac(Line::Level, Some(0));
    mac.left_in_reset();
    assert_eq!(found(&mac), Found { running: false, current: false, bases: false });
    let again = board_mac(Line::Level, Some(0));
    again.left_in_reset();
    run(&again).expect("the reset completes");
}

/// No register is read while the reset bit is set: on the board such a read never returns.
#[test]
fn nothing_is_read_while_the_mac_is_held_in_reset() {
    let mac = board_mac(Line::Level, Some(0));
    run(&mac).expect("the reset completes");
    let log = mac.log();
    let at = |word| {
        let write = |a: &Access| *a == Access::Write(DMA_CONFIG, word);
        log.iter().position(write).expect("written")
    };
    assert_eq!(at(0), at(DMA_CONFIG_SOFT_RESET) + 1);
}
