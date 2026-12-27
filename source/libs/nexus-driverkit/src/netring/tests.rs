// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host tests of the network device ring (RFC-0105 §1): every reject by name, both sides.

use std::sync::Arc;

use nexus_abi::DmaRun;

use super::*;
use crate::shared_ring::HostMem;

type Mem = Arc<HostMem>;

const GEO: NetGeometry =
    NetGeometry { buf_count: 16, head_room: 64, tail_room: 16, mtu: 1500, mac: [2, 0, 0, 0, 0, 7] };

fn pair() -> (DriverSide<Mem>, StackSide<Mem>) {
    let mem = Arc::new(HostMem::new(object_bytes(GEO.buf_count).unwrap()));
    let driver = DriverSide::create(mem.clone(), GEO).unwrap();
    (driver, StackSide::attach(mem).unwrap())
}

/// The hostile peer: any descriptor, straight into a ring it produces.
fn forge(ring: &mut Producer<Mem>, buffer: u16, offset: u16, len: u16, flags: u16) {
    assert_ne!(ring.free(), Ok(0));
    ring.slot_write(0, &Descriptor { buffer, offset, len, flags }.encode()).unwrap();
    ring.publish(1).unwrap();
}

fn pop(stack: &mut StackSide<Mem>) -> Result<Option<usize>, RingError> {
    stack.rx_pop(&mut [0; BUF_BYTES])
}

#[test]
fn the_address_of_the_next_link_is_read_and_no_group_address_is_taken() {
    let (driver, stack) = pair();
    assert_eq!(stack.mac_now(), Some(GEO.mac));
    driver.set_mac([2, 1, 2, 3, 4, 5]);
    assert_eq!(stack.mac_now(), Some([2, 1, 2, 3, 4, 5]));
    assert_eq!(stack.geometry(), &GEO, "what was declared at attach stays");
    for bad in [[3, 0, 0, 0, 0, 1], [0xFF; 6], [0; 6]] {
        driver.set_mac(bad);
        assert_eq!(stack.mac_now(), None);
    }
}

#[test]
fn frames_cross_both_ways_and_every_buffer_comes_home() {
    let (mut driver, mut stack) = pair();
    assert_eq!(stack.geometry(), &GEO);
    driver.set_link(LINK_UP | (1000 << 8));
    stack.set_state(STATE_ATTACHED);
    assert_eq!((stack.link(), driver.stack_state()), (LINK_UP | (1000 << 8), STATE_ATTACHED));

    assert_eq!(stack.rx_fill(4), Ok(false));
    let buffer = driver.rx_take().unwrap().unwrap();
    driver.mem.write(driver.buffer_at(buffer).unwrap() + 64, &[0xAB; 60]);
    assert_eq!(driver.rx_complete(buffer, Some((64, 60))), Ok(false));
    let mut out = [0u8; BUF_BYTES];
    assert_eq!(stack.rx_pop(&mut out), Ok(Some(60)));
    assert!(out[..60] == [0xAB; 60] && out[60] == 0, "the frame and nothing behind it");
    assert_eq!(stack.rx_pop(&mut out[..8]), Ok(None), "nothing waits: no bound to break");

    assert_eq!(stack.tx_send(&[0xCD; 100]), Ok(Some(false)));
    let d = driver.tx_take().unwrap().unwrap();
    assert_eq!((d.offset, d.len, d.flags), (64, 100, 0));
    let mut sent = [0u8; 100];
    driver.mem.read(driver.buffer_at(d.buffer).unwrap() + 64, &mut sent);
    assert_eq!(sent, [0xCD; 100]);
    assert_eq!(driver.tx_complete(d.buffer, true), Ok(false));
    assert_eq!((stack.tx_reap(), stack.tx_reap()), (Ok(1), Ok(0)));
    assert_eq!((stack.free_buffers(), stack.bad(), driver.bad(), stack.errors()), (13, 0, 0, 0));
    assert_eq!((driver.mem.refused(), driver.buffer_at(16)), (0, None));
}

#[test]
fn a_side_parks_on_both_its_rings_and_each_edge_notifies_once() {
    let (mut driver, mut stack) = pair();
    assert_eq!((driver.sleep_arm(), stack.sleep_arm()), (Ok(true), Ok(true)));
    assert_eq!((stack.rx_fill(2), stack.rx_fill(4)), (Ok(true), Ok(false)));
    assert_eq!(stack.tx_send(&[0; 60]), Ok(Some(true)), "the tx ring's own edge");
    driver.sleep_disarm();
    assert_eq!(driver.sleep_arm(), Ok(false), "work waits: do not park");
    let buffer = driver.rx_take().unwrap().unwrap();
    assert_eq!(driver.rx_complete(buffer, None), Ok(true), "the stack sleeps: notify");
    stack.sleep_disarm();
    assert_eq!((pop(&mut stack), stack.errors(), stack.sleep_arm()), (Ok(None), 1, Ok(true)));
    let d = driver.tx_take().unwrap().unwrap();
    assert_eq!(driver.tx_complete(d.buffer, false), Ok(true));
    assert_eq!((stack.tx_reap(), stack.errors(), stack.free_buffers()), (Ok(1), 2, 13));
}

/// A driver that leaves lent buffers in `rx_free` until it can use them (a MAC re-arming a
/// cache block at a time) parks on `tx` alone: a buffer the stack lends then does not wake it,
/// a frame to send does. Starved for a buffer, it arms both, as `sleep_arm`.
#[test]
fn a_driver_not_starved_for_buffers_parks_on_tx_alone() {
    let (mut driver, mut stack) = pair();
    assert_eq!(stack.rx_fill(2), Ok(false), "the driver is awake: no notify");
    assert_eq!(driver.sleep_arm(), Ok(false), "both rings: lent buffers wait");
    driver.sleep_disarm();
    assert_eq!(driver.sleep_arm_for(false), Ok(true), "tx alone: park");
    assert_eq!(stack.rx_fill(4), Ok(false), "a lent buffer does not wake it");
    assert_eq!(stack.tx_send(&[0; 60]), Ok(Some(true)), "a frame to send does");
    driver.sleep_disarm();
    assert_eq!(driver.sleep_arm_for(false), Ok(false), "a frame waits: do not park");
    let d = driver.tx_take().unwrap().unwrap();
    assert_eq!(driver.tx_complete(d.buffer, true), Ok(false));
    assert_eq!(driver.sleep_arm_for(true), Ok(false), "starved: lent buffers must be taken");
    driver.sleep_disarm();
    while driver.rx_take().unwrap().is_some() {}
    assert_eq!(driver.sleep_arm_for(true), Ok(true));
    // The driver holds the six lent so far: lending up to eight lends two more.
    assert_eq!(stack.rx_fill(8), Ok(true), "starved and parked: a lent buffer wakes it");
}

/// A driver whose device is full leaves the stack's frames where they are: they neither keep it
/// awake nor wake it, a lent buffer still does if it asked, and with room again they count.
#[test]
fn a_driver_without_room_parks_with_frames_waiting() {
    let (mut driver, mut stack) = pair();
    assert_eq!(stack.tx_send(&[0; 60]), Ok(Some(false)), "the driver is awake: no notify");
    assert_eq!(driver.sleep_arm_on(true, true), Ok(false), "with room: do not park");
    driver.sleep_disarm();
    assert_eq!(driver.sleep_arm_on(false, true), Ok(true), "without: park");
    assert_eq!(stack.tx_send(&[0; 60]), Ok(Some(false)), "another frame does not wake it");
    assert_eq!(stack.rx_fill(2), Ok(true), "a lent buffer does");
    driver.sleep_disarm();
    assert_eq!(driver.sleep_arm_on(false, true), Ok(false), "and must be taken");
    driver.sleep_disarm();
    assert_eq!(driver.sleep_arm_on(false, false), Ok(true), "neither ring counts");
    driver.sleep_disarm();
    assert_eq!(driver.sleep_arm_on(true, false), Ok(false), "room again: the frames count");
}

/// The object offset → bus address translation every net driver uses: inside ONE run or none.
#[test]
fn test_reject_a_device_address_across_runs() {
    let runs = [DmaRun { bus: 0x1000, len: 4096 }, DmaRun { bus: 0x9000, len: 8192 }];
    assert_eq!(bus_at(&runs, 0, 2048), Some(0x1000));
    assert_eq!(bus_at(&runs, 2048, 2048), Some(0x1800));
    assert_eq!(bus_at(&runs, 4096, 2048), Some(0x9000));
    assert_eq!(bus_at(&runs, 4096 + 6144, 2048), Some(0x9000 + 6144));
    // Across two runs, past the last, no runs, a sum that overflows.
    assert_eq!(bus_at(&runs, 2049, 2048), None);
    assert_eq!(bus_at(&runs, 12288, 1), None);
    assert_eq!(bus_at(&runs, 12287, 2), None);
    assert_eq!(bus_at(&[], 0, 1), None);
    assert_eq!(bus_at(&runs, usize::MAX, 2), None);
    assert_eq!(bus_at(&[DmaRun { bus: u64::MAX, len: 4096 }], 1, 1), None);
}

#[test]
fn test_reject_descriptor_index_out_of_range() {
    let (mut driver, mut stack) = pair();
    forge(&mut driver.rx_done, 16, 64, 60, 0);
    forge(&mut driver.tx_done, u16::MAX, 0, 0, 0);
    assert_eq!((pop(&mut stack), stack.tx_reap(), stack.bad()), (Ok(None), Ok(0), 2));
    forge(&mut stack.tx, 16, 64, 60, 0);
    forge(&mut stack.rx_free, 999, 0, 0, 0);
    assert_eq!((driver.tx_take(), driver.rx_take(), driver.bad()), (Ok(None), Ok(None), 2));
    assert_eq!(driver.rx_complete(16, None), Err(RingError::Range));
    assert_eq!((stack.free_buffers(), driver.mem.refused()), (16, 0));
}

#[test]
fn test_reject_descriptor_len_beyond_buffer() {
    let (mut driver, mut stack) = pair();
    stack.rx_fill(1).unwrap();
    let buffer = driver.rx_take().unwrap().unwrap();
    // One past the tail room; past the buffer; shorter than a header; the sum of the largest.
    for (offset, len) in [(64, 1969), (2000, 60), (64, 13), (u16::MAX, u16::MAX)] {
        assert_eq!(driver.rx_complete(buffer, Some((offset, len))), Err(RingError::Range));
        forge(&mut driver.rx_done, buffer, offset, len, 0);
        assert_eq!(pop(&mut stack), Ok(None), "offset {offset} len {len}");
    }
    assert_eq!((stack.bad(), stack.free_buffers()), (4, 15), "counted; the buffer stays lent");
    assert_eq!(driver.rx_complete(buffer, Some((64, 1968))), Ok(false), "the longest fits");
    assert_eq!(stack.rx_pop(&mut [0; 1967]), Err(RingError::Range), "the caller's buffer");
    assert_eq!((pop(&mut stack), stack.free_buffers()), (Ok(Some(1968)), 16));
    forge(&mut stack.tx, 0, 64, 1969, 0);
    assert_eq!((driver.tx_take(), driver.bad()), (Ok(None), 1));
    assert_eq!(stack.tx_send(&[0; 1969]), Err(RingError::Range));
    assert_eq!(stack.tx_send(&[0; 13]), Err(RingError::Range));
}

#[test]
fn test_reject_buffer_returned_twice() {
    let (mut driver, mut stack) = pair();
    stack.rx_fill(2).unwrap();
    let buffer = driver.rx_take().unwrap().unwrap();
    assert_eq!(driver.rx_complete(buffer, Some((64, 60))), Ok(false));
    assert_eq!(driver.rx_complete(buffer, Some((64, 60))), Err(RingError::Range));
    forge(&mut driver.rx_done, buffer, 64, 60, 0);
    assert_eq!((pop(&mut stack), pop(&mut stack)), (Ok(Some(60)), Ok(None)));
    assert_eq!((stack.bad(), stack.free_buffers()), (1, 15), "in the free list once");

    stack.tx_send(&[0; 60]).unwrap();
    let sent = driver.tx_take().unwrap().unwrap().buffer;
    assert_eq!(driver.tx_complete(sent, true), Ok(false));
    assert_eq!(driver.tx_complete(sent, true), Err(RingError::Range));
    forge(&mut driver.tx_done, sent, 0, 0, 0);
    assert_eq!((stack.tx_reap(), stack.bad(), stack.free_buffers()), (Ok(1), 2, 15));
}

#[test]
fn test_reject_buffer_not_lent() {
    let (mut driver, mut stack) = pair();
    stack.rx_fill(1).unwrap(); // buffer 0 lent for receive
    stack.tx_send(&[0; 60]).unwrap(); // buffer 1 lent for send
    forge(&mut driver.rx_done, 5, 64, 60, 0); // free
    forge(&mut driver.rx_done, 1, 64, 60, 0); // lent for send
    forge(&mut driver.tx_done, 0, 0, 0, 0); // lent for receive
    forge(&mut driver.tx_done, 5, 0, 0, 0); // free
    assert_eq!((pop(&mut stack), stack.tx_reap()), (Ok(None), Ok(0)));
    assert_eq!((stack.bad(), stack.free_buffers()), (4, 14), "no table entry moved");

    assert_eq!(driver.rx_take(), Ok(Some(0)));
    forge(&mut stack.rx_free, 0, 0, 0, 0); // the driver holds it already
    forge(&mut stack.tx, 0, 64, 60, 0);
    assert_eq!(driver.rx_take(), Ok(None));
    assert_eq!(driver.tx_take().map(|d| d.map(|d| d.buffer)), Ok(Some(1)), "the real frame");
    assert_eq!((driver.tx_take(), driver.bad()), (Ok(None), 2));
    assert_eq!(driver.tx_complete(0, true), Err(RingError::Range), "held for receive");
    assert_eq!(driver.rx_complete(1, None), Err(RingError::Range), "held for send");
}

#[test]
fn test_reject_descriptor_inside_head_room() {
    let (mut driver, mut stack) = pair();
    forge(&mut stack.tx, 3, 63, 60, 0);
    forge(&mut stack.tx, 3, 0, 60, 0);
    assert_eq!((driver.tx_take(), driver.bad()), (Ok(None), 2));
    forge(&mut stack.tx, 3, 64, 60, 0);
    assert_eq!(driver.tx_take().map(|d| d.is_some()), Ok(true), "the drops changed nothing");
}

#[test]
fn test_reject_descriptor_reserved_flags() {
    let (mut driver, mut stack) = pair();
    stack.rx_fill(2).unwrap(); // buffers 0 and 1
    stack.tx_send(&[0; 60]).unwrap(); // buffer 2
    forge(&mut driver.rx_done, 0, 64, 60, 2);
    forge(&mut driver.rx_done, 0, 64, 60, 3);
    forge(&mut driver.tx_done, 2, 0, 0, 0x8000);
    assert_eq!((pop(&mut stack), stack.tx_reap(), stack.bad()), (Ok(None), Ok(0), 3));
    assert_eq!((stack.free_buffers(), stack.errors()), (13, 0));

    let (mut driver, mut stack) = pair();
    forge(&mut stack.tx, 9, 64, 60, FLAG_ERROR);
    forge(&mut stack.rx_free, 9, 0, 0, 4);
    assert_eq!((driver.tx_take(), driver.rx_take(), driver.bad()), (Ok(None), Ok(None), 2));
}

#[test]
fn test_reject_device_header_outside_the_contract() {
    let attach_after = |at: usize, word: u32| {
        let mem = Arc::new(HostMem::new(object_bytes(16).unwrap()));
        DriverSide::create(mem.clone(), GEO).unwrap();
        mem.store32(at, word);
        StackSide::attach(mem).err()
    };
    assert_eq!(attach_after(OFF_LINK, LINK_UP), None, "a live word is not the header");
    let bad = [
        (0, 0),        // magic
        (4, 2),        // version
        (8, 4096),     // buf_bytes
        (12, 24),      // buf_count: no power of two
        (12, 8),       // too few
        (12, 32),      // more than the object holds
        (12, 1 << 16), // too large for the field
        (16, 257),     // head_room
        (20, 65),      // tail_room
        (24, 575),     // mtu
        (24, 1501),
        (36, 4100),     // a ring off the line
        (40, 1 << 20),  // a ring outside the object
        (52, 12288),    // the buffers end outside the object
        (52, 8200),     // the buffers off the page
        (4096 + 12, 8), // a ring that cannot hold every buffer
    ];
    for (at, word) in bad {
        assert_eq!(attach_after(at, word), Some(RingError::BadHeader), "word {at} = {word}");
    }
    let small = Arc::new(HostMem::new(PAGE));
    assert_eq!(DriverSide::create(small.clone(), GEO).err(), Some(RingError::Range));
    assert_eq!(StackSide::attach(small).err(), Some(RingError::BadHeader));
    let mem = Arc::new(HostMem::new(object_bytes(16).unwrap()));
    let jumbo = NetGeometry { mtu: 9000, ..GEO };
    assert_eq!(DriverSide::create(mem, jumbo).err(), Some(RingError::Range));
    assert_eq!((object_bytes(24), object_bytes(8), object_bytes(16)), (None, None, Some(40960)));
}
