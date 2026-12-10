// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The driver's virtqueue against a mock used ring (TASK-0375 D3): the test plays
//! the device and writes used elements a real one must never write.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_SCOPE: `virtionetd::queue::Virtqueue` — what it writes for the device, what it accepts
//!   from it
//! TEST_SCENARIOS: the descriptor and avail entry of a lend; the round trip across the wrap of
//!   the ring and of the 16-bit index; a full queue; rejects: id out of range, id not lent (and
//!   returned twice), length beyond the buffer, used index beyond what is in flight, a queue
//!   outside its memory

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::rc::Rc;

use nexus_abi::SharedMem;
use nexus_driverkit::shared_ring::HostMem;
use virtionetd::queue::{Reject, Used, Virtqueue, AVAIL_AT, QUEUE_BYTES, QUEUE_SIZE, USED_AT};

/// The second page: a queue must not depend on sitting at offset 0.
const BASE: usize = QUEUE_BYTES;

fn queue() -> (Rc<HostMem>, Virtqueue<Rc<HostMem>>) {
    let mem = Rc::new(HostMem::new(2 * QUEUE_BYTES));
    let q = Virtqueue::new(mem.clone(), BASE).unwrap();
    (mem, q)
}

/// The device's side: writes one used element and moves the used index to `count`.
fn device_returns(mem: &HostMem, count: u16, id: u32, len: u32) {
    let slot = usize::from(count.wrapping_sub(1)) % usize::from(QUEUE_SIZE);
    let at = BASE + USED_AT + 4 + 8 * slot;
    mem.store32(at, id);
    mem.store32(at + 4, len);
    mem.store32(BASE + USED_AT, u32::from(count) << 16);
}

fn avail_idx(mem: &HostMem) -> u16 {
    (mem.load32(BASE + AVAIL_AT) >> 16) as u16
}

fn avail_entry(mem: &HostMem, slot: usize) -> u16 {
    let mut raw = [0u8; 2];
    mem.read(BASE + AVAIL_AT + 4 + 2 * slot, &mut raw);
    u16::from_le_bytes(raw)
}

#[test]
fn a_lend_writes_one_descriptor_and_one_avail_entry() {
    let (mem, mut q) = queue();
    assert!(q.lend(0x8000_1234, 2032, true, 7));
    assert!(q.lend(0x8000_9000, 74, false, 8));
    assert_eq!(avail_idx(&mem), 2);
    assert_eq!((avail_entry(&mem, 0), avail_entry(&mem, 1)), (0, 1));
    let mut desc = [0u8; 32];
    mem.read(BASE, &mut desc);
    assert_eq!(u64::from_le_bytes(desc[0..8].try_into().unwrap()), 0x8000_1234);
    assert_eq!(u32::from_le_bytes(desc[8..12].try_into().unwrap()), 2032);
    // WRITE for the device, no NEXT; then a buffer it only reads.
    assert_eq!(u16::from_le_bytes(desc[12..14].try_into().unwrap()), 2);
    assert_eq!(u16::from_le_bytes(desc[28..30].try_into().unwrap()), 0);
    assert_eq!((q.in_flight(), q.free()), (2, 62));
    assert_eq!(mem.refused(), 0);
}

#[test]
fn descriptors_come_back_across_the_wrap_of_the_ring_and_of_the_index() {
    let (mem, mut q) = queue();
    // Start both indices just below the 16-bit wrap is not possible from outside; 70 000
    // round trips cross the ring 1 093 times and the index once.
    let mut count = 0u16;
    for round in 0..70_000u32 {
        let token = (round % 251) as u16;
        assert!(q.lend(u64::from(round), 100, true, token));
        let id = u32::from(avail_entry(&mem, usize::from(count) % 64));
        count = count.wrapping_add(1);
        assert_eq!(avail_idx(&mem), count);
        device_returns(&mem, count, id, round % 101);
        assert_eq!(q.take_used(), Some(Ok(Used { token, len: round % 101 })));
        assert_eq!(q.take_used(), None);
    }
    assert_eq!((q.in_flight(), q.free()), (0, 64));
    assert_eq!(mem.refused(), 0);
}

#[test]
fn a_full_queue_lends_nothing_more() {
    let (mem, mut q) = queue();
    for i in 0..QUEUE_SIZE {
        assert!(q.lend(u64::from(i), 16, true, i));
    }
    assert!(!q.lend(0, 16, true, 99));
    assert_eq!((avail_idx(&mem), q.in_flight(), q.free()), (64, 64, 0));
    device_returns(&mem, 1, 63, 16);
    assert_eq!(q.take_used(), Some(Ok(Used { token: 63, len: 16 })));
    assert!(q.lend(0, 16, true, 100));
}

#[test]
fn test_reject_used_id_out_of_range() {
    let (mem, mut q) = queue();
    assert!(q.lend(0x1000, 100, true, 5));
    assert!(q.lend(0x2000, 100, true, 6));
    device_returns(&mem, 1, 64, 10);
    assert_eq!(q.take_used(), Some(Err(Reject::IdOutOfRange(64))));
    device_returns(&mem, 2, u32::MAX, 10);
    assert_eq!(q.take_used(), Some(Err(Reject::IdOutOfRange(u32::MAX))));
    // Nothing was freed and nothing indexed: both descriptors are still at the device.
    assert_eq!((q.in_flight(), q.free()), (2, 62));
    assert_eq!(q.take_used(), None);
    assert!(!q.dead());
    assert_eq!(mem.refused(), 0);
}

#[test]
fn test_reject_used_id_not_lent() {
    let (mem, mut q) = queue();
    assert!(q.lend(0x1000, 100, true, 5));
    assert!(q.lend(0x2000, 100, true, 6));
    // An id that was never lent.
    device_returns(&mem, 1, 9, 10);
    assert_eq!(q.take_used(), Some(Err(Reject::IdNotLent(9))));
    assert_eq!((q.in_flight(), q.free()), (2, 62));
    // An id returned twice: the first is taken, the second is refused.
    device_returns(&mem, 2, 0, 10);
    assert_eq!(q.take_used(), Some(Ok(Used { token: 5, len: 10 })));
    assert!(q.lend(0x3000, 100, true, 7));
    assert_eq!(q.take_used(), None);
    device_returns(&mem, 3, 1, 10);
    assert_eq!(q.take_used(), Some(Ok(Used { token: 6, len: 10 })));
    device_returns(&mem, 4, 1, 10);
    assert_eq!(q.take_used(), Some(Err(Reject::IdNotLent(1))));
    assert_eq!(q.in_flight(), 1);
}

#[test]
fn test_reject_used_len_beyond_buffer() {
    let (mem, mut q) = queue();
    assert!(q.lend(0x1000, 100, true, 5));
    device_returns(&mem, 1, 0, 101);
    assert_eq!(q.take_used(), Some(Err(Reject::LenBeyondBuffer { token: 5, len: 101 })));
    // The device did return the descriptor: it is the driver's again, without a frame.
    assert_eq!((q.in_flight(), q.free()), (0, 64));
    // The whole buffer is a length the device may report.
    assert!(q.lend(0x1000, 100, true, 6));
    device_returns(&mem, 2, 0, 100);
    assert_eq!(q.take_used(), Some(Ok(Used { token: 6, len: 100 })));
    // A buffer the device only reads has no length to bound (nothing reads it back).
    assert!(q.lend(0x1000, 100, false, 7));
    device_returns(&mem, 3, 0, u32::MAX);
    assert_eq!(q.take_used(), Some(Ok(Used { token: 7, len: u32::MAX })));
}

#[test]
fn test_reject_used_index_beyond_in_flight() {
    let (mem, mut q) = queue();
    assert!(q.lend(0x1000, 100, true, 5));
    // Two elements for one descriptor at the device.
    device_returns(&mem, 2, 0, 10);
    assert_eq!(q.take_used(), Some(Err(Reject::Index)));
    // Dead: no element is read, nothing is lent, the state did not move.
    assert!(q.dead());
    assert_eq!(q.take_used(), None);
    assert!(!q.lend(0x2000, 100, true, 6));
    assert_eq!((q.in_flight(), q.free()), (1, 0));
    // An index that moved backwards is the same fault (it wraps to a huge distance).
    let (mem, mut q) = queue();
    mem.store32(BASE + USED_AT, 0xFFFF << 16);
    assert_eq!(q.take_used(), Some(Err(Reject::Index)));
}

#[test]
fn test_reject_a_queue_outside_its_memory() {
    let mem = Rc::new(HostMem::new(2 * QUEUE_BYTES));
    assert!(Virtqueue::new(mem.clone(), 2 * QUEUE_BYTES).is_none());
    assert!(Virtqueue::new(mem.clone(), 100).is_none());
    assert!(Virtqueue::new(mem.clone(), usize::MAX - 8).is_none());
    assert!(Virtqueue::new(mem, 0).is_some());
}
