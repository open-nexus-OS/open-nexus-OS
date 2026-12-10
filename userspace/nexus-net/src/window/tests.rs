// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host tests of the TCP window protocol (`window.rs`) over `HostMem` — the rejects,
//! the shadows (a scribbled own word is never read back), the wrap on both sides, the lease
//! cycle and the wake edges. The library side is played by plain writes into the object.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: this file (run under miri: `cargo miri test -p nexus-net window`)

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::HostMem;

use super::*;
use crate::layout::{tcp_object_bytes, SESSION_BYTES};

const R: u8 = 12;
const T: u8 = 12;
const CAP: usize = 1 << 12;

fn object() -> HostMem {
    HostMem::new(tcp_object_bytes(R, T).unwrap_or(0))
}

fn pair() -> (StackWindow, ClientWindow) {
    match (StackWindow::new(R, T), ClientWindow::new(R, T)) {
        (Some(s), Some(c)) => (s, c),
        _ => panic!("12/12 is inside the contract"),
    }
}

/// The library side of RX: `bytes` land at stream position `pos` in RX storage.
fn lib_rx(mem: &HostMem, pos: u64, bytes: &[u8]) {
    for (i, b) in bytes.iter().enumerate() {
        let at = ((pos + i as u64) as usize) & (CAP - 1);
        mem.write(tcp_rx_at() + at, &[*b]);
    }
}

fn tx_byte(mem: &HostMem, phys: usize) -> u8 {
    let mut b = [0u8];
    mem.read(tcp_tx_at(R) + phys, &mut b);
    b[0]
}

#[test]
fn ranges_outside_the_contract_are_refused() {
    assert!(StackWindow::new(11, 12).is_none());
    assert!(ClientWindow::new(12, 21).is_none());
}

#[test]
fn test_reject_rx_tail_beyond_head() {
    let mem = object();
    let (mut s, _) = pair();
    lib_rx(&mem, 0, &[7; 100]);
    s.publish_rx_head(&mem, 100);
    mem.store64(tcp::RX_TAIL, 500);
    assert_eq!(s.apply_rx_tail(&mem), 100, "clamped to the published head");
    assert_eq!(s.rejects().rx_tail_beyond_head, 1);
    // A tail behind the applied one is just as foreign: clamped, counted, never a panic.
    s.publish_rx_head(&mem, 150);
    mem.store64(tcp::RX_TAIL, 3);
    assert_eq!(s.apply_rx_tail(&mem), 50);
    assert_eq!(s.rejects().rx_tail_beyond_head, 2);
    assert_eq!(s.rx_applied(), 150);
    mem.store64(tcp::RX_TAIL, u64::MAX);
    assert_eq!(s.apply_rx_tail(&mem), 0, "nothing published beyond what was applied");
}

#[test]
fn test_reject_tx_commit_beyond_lease() {
    let mem = object();
    let (mut s, _) = pair();
    s.issue_lease(&mem, 10, 50);
    let epoch = mem.load32(tcp::TX_EPOCH);
    mem.store64(tcp::TX_COMMIT, tx_commit(epoch, 80));
    assert_eq!(s.take_commit(&mem), Some(50));
    assert_eq!(s.rejects().tx_commit_beyond_lease, 1);
    assert_eq!(s.take_commit(&mem), None, "one commit per lease");
    // A commit against a lease of no bytes closes it with nothing applied.
    s.issue_lease(&mem, 0, 0);
    mem.store64(tcp::TX_COMMIT, tx_commit(mem.load32(tcp::TX_EPOCH), u32::MAX));
    assert_eq!(s.take_commit(&mem), Some(0));
    assert_eq!(s.rejects().tx_commit_beyond_lease, 2);
}

#[test]
fn test_reject_tx_commit_of_a_stale_epoch() {
    let mem = object();
    let (mut s, _) = pair();
    s.issue_lease(&mem, 0, 100);
    let epoch = mem.load32(tcp::TX_EPOCH);
    mem.store64(tcp::TX_COMMIT, tx_commit(epoch + 5, 10));
    assert_eq!(s.take_commit(&mem), None);
    assert_eq!(s.take_commit(&mem), None);
    assert_eq!(s.rejects().tx_commit_stale_epoch, 1, "one stale word is counted once");
    mem.store64(tcp::TX_COMMIT, tx_commit(epoch, 10));
    assert_eq!(s.take_commit(&mem), Some(10));
    // The applied word staying in place across the next lease is normal, not stale.
    s.issue_lease(&mem, 10, 90);
    assert_eq!(s.take_commit(&mem), None);
    assert_eq!(s.rejects().tx_commit_stale_epoch, 1);
}

#[test]
fn test_reject_scribbled_stack_words_are_never_read_back() {
    let mem = object();
    let (mut s, _) = pair();
    s.publish_rx_head(&mem, 40);
    s.issue_lease(&mem, 8, 16);
    let epoch = mem.load32(tcp::TX_EPOCH);
    // The client overwrites every stack word.
    mem.store64(tcp::RX_HEAD, 1 << 40);
    mem.store32(tcp::TX_LEN, u32::MAX);
    mem.store32(tcp::TX_OFF, 77);
    mem.store32(tcp::TX_EPOCH, epoch + 9);
    mem.store64(tcp::RX_TAIL, 1 << 40);
    assert_eq!(s.apply_rx_tail(&mem), 40, "the shadow head bounds the tail");
    mem.store64(tcp::TX_COMMIT, tx_commit(epoch, 1000));
    assert_eq!(s.take_commit(&mem), Some(16), "the shadow lease bounds the commit");
    assert_eq!(s.lease(), None);
}

#[test]
fn rx_wraps_in_place_and_the_tail_comes_back() {
    let mem = object();
    let (mut s, mut c) = pair();
    // Move both sides to just before the wrap.
    let start = (CAP - 10) as u64;
    lib_rx(&mem, 0, &vec![0u8; CAP - 10]);
    s.publish_rx_head(&mem, start);
    assert!(c.consume(&mem, CAP - 10), "more than half was full: the stack asked for a kick");
    assert_eq!(s.apply_rx_tail(&mem), CAP - 10);
    assert_eq!(s.rx_phys(), CAP - 10);
    let data: Vec<u8> = (0..30u8).collect();
    lib_rx(&mem, start, &data);
    assert!(s.publish_rx_head(&mem, start + 30), "tail stood at the old head: READABLE");
    let mut out = [0u8; 64];
    assert_eq!(c.read(&mem, &mut out), 30);
    assert_eq!(&out[..30], &data[..]);
    assert!(!c.consume(&mem, 12), "less than half full: no kick wanted");
    assert_eq!(s.apply_rx_tail(&mem), 12);
    assert_eq!(c.read(&mem, &mut out[..4]), 4);
    assert_eq!(&out[..4], &data[12..16]);
    assert!(!c.consume(&mem, 1000));
    assert_eq!(c.readable(&mem), 0);
    assert_eq!(s.apply_rx_tail(&mem), 18);
    assert_eq!(s.rejects(), WindowRejects::default());
}

#[test]
fn readable_edge_only_when_the_client_had_caught_up() {
    let mem = object();
    let (mut s, mut c) = pair();
    assert!(s.publish_rx_head(&mem, 10));
    assert!(!s.publish_rx_head(&mem, 20), "client still behind: no edge");
    assert!(!s.publish_rx_head(&mem, 20), "no growth: no store, no edge");
    c.consume(&mem, 20);
    s.apply_rx_tail(&mem);
    assert!(s.publish_rx_head(&mem, 25));
}

#[test]
fn the_lease_cycle_wraps_and_waits_for_the_next_epoch() {
    let mem = object();
    let (mut s, mut c) = pair();
    assert_eq!(c.lease(&mem), None, "no lease before the stack issues one");
    assert!(!s.leased_once());
    s.issue_lease(&mem, CAP - 10, 30);
    assert_eq!(c.lease(&mem), Some(30));
    let data: Vec<u8> = (100..130u8).collect();
    assert_eq!(c.write(&mem, &data[..25]), 25);
    assert_eq!(c.write(&mem, &data[25..]), 5);
    assert_eq!(c.write(&mem, &data), 0, "the lease is full");
    for (i, b) in data.iter().enumerate() {
        assert_eq!(tx_byte(&mem, (CAP - 10 + i) & (CAP - 1)), *b);
    }
    assert!(c.commit(&mem));
    assert!(!c.commit(&mem), "one commit per lease");
    assert_eq!(c.lease(&mem), None, "waits for the next epoch");
    assert_eq!(s.take_commit(&mem), Some(30));
    assert!(!s.issue_lease(&mem, 20, 100), "the client did not ask for WRITABLE");
    assert_eq!(c.lease(&mem), Some(100));
    assert_eq!(c.filled(), 0);
}

#[test]
fn a_lease_only_grows_and_is_not_reissued_while_open() {
    let mem = object();
    let (mut s, mut c) = pair();
    s.issue_lease(&mem, 4, 10);
    let epoch = mem.load32(tcp::TX_EPOCH);
    assert!(!s.issue_lease(&mem, 0, CAP));
    assert_eq!(mem.load32(tcp::TX_EPOCH), epoch, "an open lease is never replaced");
    assert!(!s.grow_lease(&mem, 5));
    assert_eq!(c.lease(&mem), Some(10));
    c.write(&mem, &[1; 6]);
    s.grow_lease(&mem, 40);
    assert_eq!(c.lease(&mem), Some(34), "growth is picked up, the fill is kept");
    assert_eq!(s.lease(), Some(Lease { epoch, off: 4, len: 40 }));
}

#[test]
fn writable_edge_only_when_asked() {
    let mem = object();
    let (mut s, mut c) = pair();
    assert!(!s.issue_lease(&mem, 0, 10));
    c.want_writable(&mem, true);
    assert!(s.grow_lease(&mem, 20));
    c.want_writable(&mem, false);
    assert!(!s.grow_lease(&mem, 30));
}

#[test]
fn the_epoch_skips_zero() {
    let mem = object();
    let (mut s, _) = pair();
    s.lease.epoch = u32::MAX;
    s.issue_lease(&mem, 0, 1);
    assert_eq!(mem.load32(tcp::TX_EPOCH), 1);
    mem.store64(tcp::TX_COMMIT, 0);
    s.close_lease();
    assert_eq!(s.take_commit(&mem), None, "a zeroed commit word never applies");
}

#[test]
fn one_kick_answers_one_park() {
    let session = HostMem::new(SESSION_BYTES);
    assert!(!take_kick(&session));
    arm_kick(&session);
    assert!(take_kick(&session));
    assert!(!take_kick(&session));
}
