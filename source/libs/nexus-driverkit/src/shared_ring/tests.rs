// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Host tests of the shared ring (RFC-0125): every reject, the wake protocol, two threads.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

use super::*;

type Mem<'a> = &'a HostMem;

fn pair(mem: &HostMem, slot_bytes: usize, slots: u32) -> (Producer<Mem<'_>>, Consumer<Mem<'_>>) {
    let producer = Ring::init(mem, 0, slot_bytes, slots).unwrap().into_producer();
    let consumer = Ring::attach(mem, 0, slot_bytes, slots).unwrap().into_consumer();
    (producer, consumer)
}

/// Writes and publishes one item; whether the consumer must be notified.
fn send(p: &mut Producer<Mem<'_>>, v: u32) -> bool {
    assert_ne!(p.free(), Ok(0));
    p.slot_write(0, &v.to_le_bytes()).unwrap();
    p.publish(1).unwrap()
}

/// Reads and consumes one item; whether the producer must be notified.
fn take(c: &mut Consumer<Mem<'_>>) -> (u32, bool) {
    let mut raw = [0u8; 4];
    assert_ne!(c.available(), Ok(0));
    c.slot_read(0, &mut raw).unwrap();
    (u32::from_le_bytes(raw), c.consume(1).unwrap())
}

/// What `attach` says after `edit` rewrote the header a creator made (S = 8, N = 16).
fn attach_after(edit: impl Fn(&HostMem)) -> Option<RingError> {
    let mem = HostMem::new(4096);
    Ring::init(&mem, 0, 8, 16).unwrap();
    edit(&mem);
    Ring::attach(&mem, 0, 8, 16).err()
}

#[test]
fn items_cross_in_order_across_the_wrap_of_the_ring_and_of_the_index() {
    let mem = HostMem::new(4096);
    let (mut p, mut c) = pair(&mem, 4, 4);
    // Both sides just short of 2^32, as after a long life.
    let start = u32::MAX - 2;
    (p.0.mine, p.0.peer, c.0.mine, c.0.peer) = (start, start, start, start);
    mem.store32(OFF_HEAD, start);
    mem.store32(OFF_TAIL, start);
    for v in 0..10u32 {
        assert_eq!(p.free(), Ok(4 - v % 2));
        send(&mut p, v);
        if v % 2 == 1 {
            assert_eq!(c.available(), Ok(2));
            assert_eq!((take(&mut c).0, take(&mut c).0), (v - 1, v));
        }
    }
    assert_eq!((c.available(), p.free(), mem.refused()), (Ok(0), Ok(4), 0));
}

#[test]
fn test_reject_attach_bad_magic() {
    assert_eq!(attach_after(|_| ()), None, "the untouched header attaches");
    assert_eq!(attach_after(|m| m.store32(OFF_MAGIC, MAGIC + 1)), Some(RingError::BadHeader));
}

#[test]
fn test_reject_attach_bad_version() {
    let v2 = 2 | ((HEADER_BYTES as u32) << 16);
    assert_eq!(attach_after(|m| m.store32(OFF_VERSION, v2)), Some(RingError::BadHeader));
    let short = VERSION | (128 << 16);
    assert_eq!(attach_after(|m| m.store32(OFF_VERSION, short)), Some(RingError::BadHeader));
}

#[test]
fn test_reject_attach_slot_size_mismatch() {
    assert_eq!(attach_after(|m| m.store32(OFF_SLOT_BYTES, 16)), Some(RingError::BadHeader));
    let mem = HostMem::new(4096);
    Ring::init(&mem, 0, 8, 16).unwrap();
    assert_eq!(Ring::attach(&mem, 0, 4, 16).err(), Some(RingError::BadHeader));
    assert_eq!(Ring::attach(&mem, 0, 3, 16).err(), Some(RingError::Range), "the caller's S");
    assert_eq!(Ring::attach(&mem, 32, 8, 16).err(), Some(RingError::Range), "off the line");
    assert_eq!(Ring::attach(&mem, 4032, 8, 16).err(), Some(RingError::Range), "no header");
}

#[test]
fn test_reject_attach_slots_not_power_of_two() {
    for slots in [0, 1, 12, 32, u32::MAX] {
        let got = attach_after(|m| m.store32(OFF_SLOTS, slots));
        assert_eq!(got, Some(RingError::BadHeader), "N = {slots} (the caller allows 16)");
    }
}

#[test]
fn test_reject_attach_data_beyond_mapping() {
    for data in [4032, 0, 64, 200, u32::MAX - 63] {
        let got = attach_after(|m| m.store32(OFF_DATA, data));
        assert_eq!(got, Some(RingError::BadHeader), "data_offset = {data}");
    }
    let mem = HostMem::new(256);
    assert_eq!(Ring::init(&mem, 0, 8, 16).err(), Some(RingError::Range), "320 bytes needed");
}

#[test]
fn test_reject_published_beyond_capacity() {
    let mem = HostMem::new(4096);
    let (_p, mut c) = pair(&mem, 4, 8);
    mem.store32(OFF_HEAD, 9);
    assert_eq!(c.available(), Err(RingError::PeerIndex));
    mem.store32(OFF_HEAD, 1);
    assert_eq!(c.available(), Err(RingError::PeerIndex), "dead stays dead");
    assert_eq!(c.slot_read(0, &mut [0; 4]), Err(RingError::PeerIndex));
    assert_eq!(
        (c.consume(0), c.sleep_arm()),
        (Err(RingError::PeerIndex), Err(RingError::PeerIndex))
    );
    assert_eq!((c.faults(), mem.load32(OFF_TAIL), mem.load32(OFF_CONS_WAKE)), (5, 0, 0));
}

#[test]
fn test_reject_consumed_beyond_published() {
    let mem = HostMem::new(4096);
    let (mut p, _c) = pair(&mem, 4, 8);
    send(&mut p, 7);
    mem.store32(OFF_TAIL, 2);
    assert_eq!(p.free(), Err(RingError::PeerIndex));
    assert_eq!(p.slot_write(0, &[0; 4]), Err(RingError::PeerIndex));
    assert_eq!((p.publish(1), p.faults()), (Err(RingError::PeerIndex), 3));
    assert_eq!(mem.load32(OFF_HEAD), 1, "no index published by a dead side");
}

#[test]
fn test_reject_index_moves_backwards() {
    let mem = HostMem::new(4096);
    let (mut p, mut c) = pair(&mem, 4, 8);
    assert!(!(send(&mut p, 1) || send(&mut p, 2) || send(&mut p, 3)));
    assert_eq!(c.available(), Ok(3));
    mem.store32(OFF_HEAD, 2);
    assert_eq!(c.available(), Err(RingError::PeerIndex), "head 3 -> 2");
    mem.store32(OFF_TAIL, 2);
    assert_eq!(p.free(), Ok(7));
    mem.store32(OFF_TAIL, 1);
    assert_eq!(p.free(), Err(RingError::PeerIndex), "tail 2 -> 1");
}

#[test]
fn test_reject_slot_this_side_may_not_touch() {
    let mem = HostMem::new(4096);
    let (mut p, mut c) = pair(&mem, 4, 2);
    assert_eq!(c.slot_read(0, &mut [0; 4]), Err(RingError::Range), "nothing published");
    assert_eq!(p.slot_write(2, &[0; 4]), Err(RingError::Range), "beyond the ring");
    assert_eq!(p.slot_write(0, &[0; 3]), Err(RingError::Range), "not one slot");
    assert_eq!((p.publish(3), c.consume(1)), (Err(RingError::Range), Err(RingError::Range)));
    assert!(!(send(&mut p, 1) || send(&mut p, 2)));
    assert_eq!(p.slot_write(0, &[0; 4]), Err(RingError::Range), "full");
    assert_eq!((p.faults(), c.faults(), mem.refused()), (0, 0, 0));
}

#[test]
fn header_rewritten_after_attach_changes_nothing() {
    let mem = HostMem::new(4096);
    let (mut p, mut c) = pair(&mem, 4, 4);
    for (at, v) in [(OFF_MAGIC, 0), (OFF_SLOT_BYTES, 64), (OFF_SLOTS, 1 << 20), (OFF_DATA, 1 << 30)]
    {
        mem.store32(at, v);
    }
    for v in 0..9u32 {
        send(&mut p, v);
        assert_eq!((c.available(), take(&mut c).0), (Ok(1), v));
    }
    assert_eq!((p.free(), p.slots(), c.slots(), mem.refused()), (Ok(4), 4, 4, 0));
}

#[test]
fn one_notify_per_edge_while_the_peer_sleeps_and_none_while_it_runs() {
    let mem = HostMem::new(4096);
    let (mut p, mut c) = pair(&mem, 4, 2);
    assert!(!send(&mut p, 1), "the consumer runs: no notify");
    assert_eq!(c.sleep_arm(), Ok(false), "an item is there: do not park");
    assert_eq!(mem.load32(OFF_CONS_WAKE), 0, "and leave no flag behind");
    assert_eq!(take(&mut c), (1, false), "the producer runs: no notify");
    assert_eq!(c.sleep_arm(), Ok(true), "empty: park");
    assert!(send(&mut p, 2), "empty -> non-empty under a sleeper: ONE notify");
    assert!(!send(&mut p, 3), "the wake is already on its way");
    c.sleep_disarm();
    assert_eq!(p.wait_space_arm(), Ok(true), "full: the producer parks");
    assert_eq!(take(&mut c), (2, true), "full -> space under a sleeper: ONE notify");
    assert_eq!(take(&mut c), (3, false), "the wake is already on its way");
    p.wait_space_disarm();
    assert_eq!((p.free(), p.wait_space_arm()), (Ok(2), Ok(false)), "space: do not park");
    assert_eq!(mem.load32(OFF_PROD_WAKE), 0, "and leave no flag behind");
    assert!(!send(&mut p, 4), "nobody sleeps: no notify");
}

#[test]
fn test_reject_host_mem_word_outside_or_unaligned() {
    let mem = HostMem::new(64);
    mem.store32(62, 7);
    mem.store64(60, 7);
    mem.write(60, &[1; 8]);
    let mut out = [9u8; 8];
    mem.read(60, &mut out);
    assert_eq!((mem.load32(64), mem.swap32(2, 1), mem.load64(64), mem.refused()), (0, 0, 0, 7));
    assert_eq!(out, [1, 1, 1, 1, 9, 9, 9, 9], "a copy is clamped at the end");
    assert_eq!((mem.load32(60), mem.load64(56)), (0x0101_0101, 0x0101_0101 << 32));
}

/// The host stand-in for a notify endpoint: a queue of one wake.
#[derive(Default)]
struct Notify(Mutex<bool>, Condvar);

impl Notify {
    fn send(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_one();
    }

    fn park(&self) {
        let mut queued = self.0.lock().unwrap();
        while !*queued {
            let (guard, wait) = self.1.wait_timeout(queued, Duration::from_secs(60)).unwrap();
            assert!(*guard || !wait.timed_out(), "lost wake: parked and nobody notified");
            queued = guard;
        }
        *queued = false;
    }
}

#[test]
fn no_lost_wake_two_threads() {
    const COUNT: u32 = if cfg!(miri) { 3_000 } else { 1_000_000 };
    let mem = HostMem::new(4096);
    let (mut p, mut c) = pair(&mem, 4, 64);
    let (items, space) = (Notify::default(), Notify::default());
    let (notifies, arms) = std::thread::scope(|scope| {
        let producer = scope.spawn(|| {
            let (mut next, mut notifies) = (0u32, 0u32);
            while next < COUNT {
                let n = p.free().unwrap().min(COUNT - next);
                if n == 0 {
                    if p.wait_space_arm().unwrap() {
                        space.park();
                    }
                    p.wait_space_disarm();
                    continue;
                }
                (0..n).for_each(|i| p.slot_write(i, &(next + i).to_le_bytes()).unwrap());
                next += n;
                if p.publish(n).unwrap() {
                    notifies += 1;
                    items.send();
                }
            }
            notifies
        });
        let (mut expect, mut arms) = (0u32, 0u32);
        while expect < COUNT {
            let n = c.available().unwrap();
            if n == 0 {
                arms += 1;
                if c.sleep_arm().unwrap() {
                    items.park();
                }
                c.sleep_disarm();
                continue;
            }
            for i in 0..n {
                let mut raw = [0u8; 4];
                c.slot_read(i, &mut raw).unwrap();
                assert_eq!(u32::from_le_bytes(raw), expect + i, "lost, duplicated or torn");
            }
            expect += n;
            if c.consume(n).unwrap() {
                space.send();
            }
        }
        (producer.join().unwrap(), arms)
    });
    assert_eq!((c.available(), c.faults(), mem.refused()), (Ok(0), 0, 0));
    println!("no_lost_wake_two_threads: items={COUNT} notifies={notifies} sleep_arms={arms}");
    assert!(notifies <= arms, "a notify without an armed sleep: {notifies} > {arms}");
}
