// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the client's side of a session's event ring (RFC-0105 §2 "Session object"), pure
//! over any `SharedMem` so the host tests drive it against a real RFC-0125 producer. Events
//! are read through `shared_ring::Consumer` (header checked once at attach, every index
//! bounded) and `Event::decode` (an unknown kind or a dirty reserved field is counted and
//! skipped). Events the caller is not waiting for stay in a bounded queue in arrival order —
//! never dropped: when the queue is full the client stops reading the ring (the ring is the
//! queue; a full ring makes the stack count `overflow`) and the waiting caller is told to
//! rescan its sockets' levels. A moved `overflow` word means the same: every event is an edge
//! of a level kept in the socket's header.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below over `HostMem` (order, filtered take, overflow rescan, a
//!   full queue leaves the ring untouched, a malformed event is skipped)

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::{Consumer, Ring, RingError};

use crate::layout::{Event, EVENT_BYTES, EVENT_RING_BASE, EVENT_SLOTS, SESSION_OVERFLOW};

/// Events a session keeps that nobody has taken yet.
pub const QUEUE_MAX: usize = 64;

/// A bounded FIFO of events, in arrival order.
pub struct EventQueue {
    buf: [Option<Event>; QUEUE_MAX],
    head: usize,
    len: usize,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl EventQueue {
    pub const fn new() -> Self {
        Self { buf: [None; QUEUE_MAX], head: 0, len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_full(&self) -> bool {
        self.len == QUEUE_MAX
    }

    /// Appends; `false` (and nothing stored) when full.
    pub fn push(&mut self, e: Event) -> bool {
        if self.is_full() {
            return false;
        }
        self.buf[(self.head + self.len) % QUEUE_MAX] = Some(e);
        self.len += 1;
        true
    }

    /// The oldest event.
    pub fn pop(&mut self) -> Option<Event> {
        self.take(|_| true)
    }

    /// The oldest event `want` accepts; every other keeps its place and order.
    pub fn take(&mut self, mut want: impl FnMut(&Event) -> bool) -> Option<Event> {
        let found = (0..self.len)
            .find(|i| self.buf[(self.head + i) % QUEUE_MAX].as_ref().is_some_and(&mut want))?;
        let e = self.buf[(self.head + found) % QUEUE_MAX].take();
        // Close the gap: shift the younger events one place towards the head.
        for i in found..self.len - 1 {
            self.buf[(self.head + i) % QUEUE_MAX] = self.buf[(self.head + i + 1) % QUEUE_MAX];
        }
        self.buf[(self.head + self.len - 1) % QUEUE_MAX] = None;
        self.len -= 1;
        e
    }
}

/// The consuming end of a session's event ring plus the session's queue.
pub struct Events<M> {
    ring: Consumer<M>,
    words: M,
    queue: EventQueue,
    overflow_seen: u32,
    rescan: bool,
    malformed: u32,
}

impl<M: SharedMem + Clone> Events<M> {
    /// Attaches to the session object's ring (`slots` = what the `OPEN` answer announced; the
    /// ring's own header is checked against it and against the contract's bound).
    pub fn attach(mem: M, slots: u16) -> Result<Self, RingError> {
        let max = EVENT_SLOTS.min(u32::from(slots));
        let ring = Ring::attach(mem.clone(), EVENT_RING_BASE, EVENT_BYTES, max)?.into_consumer();
        let overflow_seen = mem.load32(SESSION_OVERFLOW);
        Ok(Self {
            ring,
            words: mem,
            queue: EventQueue::new(),
            overflow_seen,
            rescan: false,
            malformed: 0,
        })
    }

    /// The session object (for the kick word).
    pub fn words(&self) -> &M {
        &self.words
    }

    /// Moves what the ring holds into the queue while the queue has room. `Err` = the stack
    /// broke the ring (the session is dead for this client).
    pub fn pull(&mut self) -> Result<(), RingError> {
        let overflow = self.words.load32(SESSION_OVERFLOW);
        if overflow != self.overflow_seen {
            self.overflow_seen = overflow;
            self.rescan = true;
        }
        while !self.queue.is_full() {
            if self.ring.available()? == 0 {
                break;
            }
            let mut raw = [0u8; EVENT_BYTES];
            self.ring.slot_read(0, &mut raw)?;
            // The stack never waits for space (a full ring drops and counts): no notify owed.
            let _ = self.ring.consume(1)?;
            match Event::decode(&raw) {
                Some(e) => {
                    let _ = self.queue.push(e);
                }
                None => self.malformed = self.malformed.wrapping_add(1),
            }
        }
        Ok(())
    }

    /// The oldest event.
    pub fn next_event(&mut self) -> Result<Option<Event>, RingError> {
        self.pull()?;
        Ok(self.queue.pop())
    }

    /// The oldest event `want` accepts; the others stay queued. With the queue full and no
    /// match the ring may hold it: the caller is told to rescan ([`Self::take_rescan`]).
    pub fn next_matching(
        &mut self,
        want: impl FnMut(&Event) -> bool,
    ) -> Result<Option<Event>, RingError> {
        self.pull()?;
        let found = self.queue.take(want);
        if found.is_none() && self.queue.is_full() {
            self.rescan = true;
        }
        Ok(found)
    }

    /// Drops the queued events of `sock` (the client closed it; nobody will wait for them).
    /// Returns how many.
    pub fn forget(&mut self, sock: u32) -> usize {
        let mut n = 0;
        while self.queue.take(|e| e.sock == sock).is_some() {
            n += 1;
        }
        n
    }

    /// Drops every event `stale` accepts — from the queue and from what the ring holds behind
    /// it (stale edges of a level the caller is about to read). Returns how many.
    pub fn discard(&mut self, mut stale: impl FnMut(&Event) -> bool) -> Result<usize, RingError> {
        let mut n = 0;
        loop {
            self.pull()?;
            let mut removed = 0;
            while self.queue.take(&mut stale).is_some() {
                removed += 1;
            }
            n += removed;
            if removed == 0 {
                return Ok(n);
            }
        }
    }

    /// `true` once after events may have been lost to the client's view (the stack's ring
    /// overflowed, or the queue is full): re-read the levels in the sockets' headers.
    pub fn take_rescan(&mut self) -> bool {
        core::mem::take(&mut self.rescan)
    }

    /// Before parking: `true` = the ring is still empty, park on the event endpoint; `false` =
    /// events appeared (or the queue is full and the ring is not empty), do not.
    pub fn sleep_arm(&mut self) -> Result<bool, RingError> {
        self.ring.sleep_arm()
    }

    /// Awake again: the stack need not notify.
    pub fn sleep_disarm(&mut self) {
        self.ring.sleep_disarm();
    }

    /// Events that did not decode, so far.
    pub fn malformed(&self) -> u32 {
        self.malformed
    }

    /// Events queued now.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }
}

#[cfg(all(test, nexus_env = "host"))]
mod tests {
    use super::*;
    use crate::layout::{event, SESSION_BYTES};
    use nexus_driverkit::shared_ring::{HostMem, Producer};

    fn pair(mem: &HostMem) -> (Producer<&HostMem>, Events<&HostMem>) {
        let ring = Ring::init(mem, EVENT_RING_BASE, EVENT_BYTES, EVENT_SLOTS).expect("init");
        let events = Events::attach(mem, EVENT_SLOTS as u16).expect("attach");
        (ring.into_producer(), events)
    }

    fn ev(kind: u8, sock: u32) -> Event {
        Event { kind, flags: 0, sock, a: 0, b: 0 }
    }

    fn send(p: &mut Producer<&HostMem>, e: Event) {
        assert!(p.free().expect("free") > 0);
        p.slot_write(0, &e.encode()).expect("write");
        p.publish(1).expect("publish");
    }

    #[test]
    fn events_come_in_order_and_a_filtered_take_keeps_the_rest() {
        let mem = HostMem::new(SESSION_BYTES);
        let (mut p, mut events) = pair(&mem);
        send(&mut p, ev(event::READABLE, 1));
        send(&mut p, ev(event::CONNECTED, 2));
        send(&mut p, ev(event::READABLE, 3));
        let got = events.next_matching(|e| e.sock == 2).expect("ring");
        assert_eq!(got, Some(ev(event::CONNECTED, 2)));
        assert_eq!(events.next_event().expect("ring"), Some(ev(event::READABLE, 1)));
        assert_eq!(events.next_event().expect("ring"), Some(ev(event::READABLE, 3)));
        assert_eq!(events.next_event().expect("ring"), None);
        assert!(!events.take_rescan());
    }

    #[test]
    fn a_closed_socket_takes_its_queued_events_along() {
        let mem = HostMem::new(SESSION_BYTES);
        let (mut p, mut events) = pair(&mem);
        send(&mut p, ev(event::READABLE, 1));
        send(&mut p, ev(event::CLOSED, 2));
        send(&mut p, ev(event::WRITABLE, 1));
        events.pull().expect("ring");
        assert_eq!(events.forget(1), 2);
        assert_eq!(events.next_event().expect("ring"), Some(ev(event::CLOSED, 2)));
        assert_eq!(events.next_event().expect("ring"), None);
    }

    #[test]
    fn stale_edges_are_discarded_past_a_full_queue() {
        let mem = HostMem::new(SESSION_BYTES);
        let (mut p, mut events) = pair(&mem);
        for _ in 0..(QUEUE_MAX + 10) {
            send(&mut p, ev(event::READABLE, 1));
        }
        send(&mut p, ev(event::CLOSED, 1));
        let stale = |e: &Event| e.sock == 1 && e.kind == event::READABLE;
        assert_eq!(events.discard(stale).expect("ring"), QUEUE_MAX + 10);
        assert_eq!(events.next_event().expect("ring"), Some(ev(event::CLOSED, 1)));
    }

    #[test]
    fn a_moved_overflow_word_asks_for_a_rescan_once() {
        let mem = HostMem::new(SESSION_BYTES);
        let (_p, mut events) = pair(&mem);
        mem.store32(SESSION_OVERFLOW, 3);
        assert_eq!(events.next_event().expect("ring"), None);
        assert!(events.take_rescan());
        assert!(!events.take_rescan());
        assert_eq!(events.next_event().expect("ring"), None);
        assert!(!events.take_rescan(), "the same value is no new loss");
    }

    #[test]
    fn a_full_queue_leaves_the_ring_untouched_and_drops_nothing() {
        let mem = HostMem::new(SESSION_BYTES);
        let (mut p, mut events) = pair(&mem);
        for i in 0..(QUEUE_MAX as u32 + 5) {
            send(&mut p, ev(event::READABLE, i));
        }
        // Nobody wants these: the queue fills, the ring keeps the rest, a rescan is asked for.
        assert_eq!(events.next_matching(|e| e.kind == event::PING).expect("ring"), None);
        assert!(events.take_rescan());
        assert_eq!(events.queued(), QUEUE_MAX);
        for i in 0..(QUEUE_MAX as u32 + 5) {
            assert_eq!(events.next_event().expect("ring"), Some(ev(event::READABLE, i)));
        }
        assert_eq!(events.next_event().expect("ring"), None);
    }

    #[test]
    fn test_reject_a_malformed_event_is_counted_and_skipped() {
        let mem = HostMem::new(SESSION_BYTES);
        let (mut p, mut events) = pair(&mem);
        let mut bad = ev(event::READABLE, 1).encode();
        bad[0] = 0x7F;
        p.slot_write(0, &bad).expect("write");
        p.publish(1).expect("publish");
        send(&mut p, ev(event::CLOSED, 4));
        assert_eq!(events.next_event().expect("ring"), Some(ev(event::CLOSED, 4)));
        assert_eq!(events.malformed(), 1);
    }

    #[test]
    fn test_reject_a_ring_header_beyond_the_announced_slots() {
        let mem = HostMem::new(SESSION_BYTES);
        let _ring = Ring::init(&mem, EVENT_RING_BASE, EVENT_BYTES, EVENT_SLOTS).expect("init");
        assert!(Events::attach(&mem, 16).is_err(), "the header names more slots than announced");
    }

    #[test]
    fn the_client_parks_only_on_an_empty_ring() {
        let mem = HostMem::new(SESSION_BYTES);
        let (mut p, mut events) = pair(&mem);
        assert!(events.sleep_arm().expect("arm"));
        send(&mut p, ev(event::ACCEPTED, 7));
        events.sleep_disarm();
        assert!(!events.sleep_arm().expect("arm"), "an item arrived: do not park");
        events.sleep_disarm();
        assert_eq!(events.next_event().expect("ring"), Some(ev(event::ACCEPTED, 7)));
    }
}
