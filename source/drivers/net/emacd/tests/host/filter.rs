// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The MAC's group filter against the model (TASK-0331 P1): after start a frame to a group
//! address reaches the device ring, the four hash words are written (all ones) before receive is
//! enabled and never again, and the address control stays filter 1 only. The model drops a group
//! frame on zero words and fails the test on any other value — the hash function is not measured.

use emacd::regs::{
    MAC_ADDRESS_CONTROL, MAC_ADDRESS_FILTER1, MAC_RX_CONTROL, MAC_RX_ENABLE, MULTICAST_HASH,
};

use super::super::model::mac::{Access, Line};
use super::World;

/// A frame to a group address (an IPv4 group's MAC), told apart by `seq`.
fn group_frame(seq: u8) -> Vec<u8> {
    let mut f = vec![seq; 100];
    f[..6].copy_from_slice(&[0x01, 0x00, 0x5e, 0x2a, 0x00, 0x01]);
    f
}

#[test]
fn a_group_frame_reaches_the_ring_after_start() {
    let mut w = World::up(Line::Level);
    let before = w.got.len();
    w.mac.arrive(group_frame(7));
    w.settle();
    assert_eq!(w.got.len(), before + 1, "the group frame did not reach the device ring");
    assert_eq!(w.got[before], group_frame(7));
    // The pass that programmed the MAC reported the filter as read back from it.
    let filter = w.passes.iter().find_map(|p| p.filter).expect("the read-back");
    assert!(filter.all_groups() && filter.control == MAC_ADDRESS_FILTER1);
    assert_eq!(filter.reset, [0; 4], "the model's words before the write");
    // What the test stands on: with the words at zero the MAC drops the same frame.
    for addr in MULTICAST_HASH {
        w.mac.file.regs.borrow_mut().insert(addr, 0);
    }
    w.mac.arrive(group_frame(8));
    w.settle();
    assert_eq!(w.got.len(), before + 1, "a group frame passed a zero hash");
    // Unicast and broadcast are not the group filter's business.
    let mut broadcast = group_frame(9);
    broadcast[..6].copy_from_slice(&[0xff; 6]);
    w.mac.arrive(broadcast);
    w.settle();
    assert_eq!(w.got.len(), before + 2);
}

#[test]
fn the_group_filter_is_set_before_receive_runs() {
    let w = World::up(Line::Level);
    let log = w.mac.log();
    let rx_on = log
        .iter()
        .position(|a| matches!(*a, Access::Write(MAC_RX_CONTROL, v) if v & MAC_RX_ENABLE != 0))
        .expect("receive enabled");
    for addr in MULTICAST_HASH {
        let at = log
            .iter()
            .position(|a| matches!(*a, Access::Write(reg, 0xffff) if reg == addr))
            .unwrap_or_else(|| panic!("hash word {addr:#x} never written"));
        assert!(at < rx_on, "hash word {addr:#x} written after receive was enabled");
    }
    // Nothing else ever writes the filter: one write per word, the address control once.
    let hash_writes =
        log.iter().filter(|a| matches!(a, Access::Write(reg, _) if MULTICAST_HASH.contains(reg)));
    assert_eq!(hash_writes.count(), 4);
    let control: Vec<u32> = log
        .iter()
        .filter_map(|a| match *a {
            Access::Write(MAC_ADDRESS_CONTROL, v) => Some(v),
            _ => None,
        })
        .collect();
    assert_eq!(control, [MAC_ADDRESS_FILTER1]);
}
