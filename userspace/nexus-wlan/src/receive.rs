// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the order of received data frames: duplicates out, aggregates back in order, packet
//! numbers checked. It works on a frame's numbers and an opaque item (the driver's buffer), so
//! nothing is copied here and every item comes back exactly once, delivered or dropped.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/receive.rs (generated losses, repeats and orders)

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::cipher::read_ccmp_header;
use crate::frame::Header;

/// The most frames an access point may send ahead of a missing one.
pub const WINDOW: u16 = 64;
/// How long a missing frame is waited for: the sender's own repeats are over long before.
const WAIT: u64 = 50_000_000;
/// Traffic identifiers of quality-of-service frames, and one place for frames without.
const FLOWS: usize = 17;

/// The numbers of a data frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub flow: u8,
    pub sequence: u16,
    /// The part of a packet sent in several, and whether more follow.
    pub fragment: u8,
    pub more: bool,
    pub retry: bool,
    /// Sent to all: such frames are never part of an aggregate's order.
    pub group: bool,
    /// Packet number and key index of an encrypted frame.
    pub packet: Option<(u64, u8)>,
}

impl Arrival {
    /// Reads the numbers of a data frame from its header and the bytes behind it. `None` when the
    /// frame says it is encrypted and its packet number is missing.
    #[must_use]
    pub fn read(header: &Header, behind: &[u8]) -> Option<Arrival> {
        let packet = if header.protected { Some(read_ccmp_header(behind)?) } else { None };
        Some(Arrival {
            flow: header.tid.unwrap_or(FLOWS as u8 - 1),
            sequence: header.sequence,
            fragment: header.fragment,
            more: header.more_fragments,
            retry: header.retry,
            group: header.receiver.is_group(),
            packet,
        })
    }
}

/// Why an item was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    /// The same frame again.
    Duplicate,
    /// Its place in the order has passed.
    Late,
    /// A packet number not above the last one under this key.
    Replayed,
    /// Sent to this station alone under a key everybody in the network holds, or the reverse.
    WrongKey,
    /// A part of a packet inside an aggregate's order: the standard has no such frame.
    Fragment,
    /// The network was left.
    Reset,
}

/// What happens to an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Deliver,
    Drop(Drop),
}

struct Held<T> {
    arrival: Arrival,
    item: T,
}

/// One aggregate's order.
struct Order<T> {
    /// The next number to deliver.
    head: u16,
    size: u16,
    /// By number modulo [`WINDOW`].
    held: Box<[Option<Held<T>>]>,
    count: u16,
    /// When the missing frame is given up.
    until: u64,
}

/// The last packet number of each flow under one key.
type Packets = [u64; FLOWS];

/// The receiving side of one association.
pub struct Receive<T> {
    orders: [Option<Order<T>>; 16],
    /// Number and part of the last frame of each flow outside an aggregate.
    last: [Option<(u16, u8)>; FLOWS],
    /// The pair key at 0, the group keys at their index.
    packets: [Packets; 4],
    /// Frames of an aggregate's order that were given up.
    missing: u64,
}

impl<T> Default for Receive<T> {
    fn default() -> Self {
        Receive::new()
    }
}

impl<T> Receive<T> {
    #[must_use]
    pub fn new() -> Receive<T> {
        Receive {
            orders: core::array::from_fn(|_| None),
            last: [None; FLOWS],
            packets: [[0; FLOWS]; 4],
            missing: 0,
        }
    }

    /// Frames of an aggregate's order that did not come before their place was given up. With as
    /// many late ones the wait is too short; late ones without them came a second time.
    #[must_use]
    pub fn missing(&self) -> u64 {
        self.missing
    }

    /// A key was installed at `index` (0 = the pair key): only packet numbers above `packet` count.
    /// Frames held under the key before it are handed out first.
    pub fn installed(&mut self, index: u8, packet: u64, out: &mut impl FnMut(T, Fate)) {
        if index == 0 {
            for flow in 0..self.orders.len() {
                self.release(flow, u16::MAX, out);
            }
        }
        if let Some(packets) = self.packets.get_mut(usize::from(index)) {
            *packets = [packet; FLOWS];
        }
    }

    /// The access point sends `flow` in aggregates from number `start` on, at most `size` frames
    /// ahead.
    pub fn open(&mut self, flow: u8, start: u16, size: u16, out: &mut impl FnMut(T, Fate)) {
        self.close(flow, out);
        if let Some(order) = self.orders.get_mut(usize::from(flow)) {
            *order = Some(Order {
                head: start & 0xfff,
                size: size.clamp(1, WINDOW),
                held: (0..WINDOW).map(|_| None).collect::<Vec<_>>().into_boxed_slice(),
                count: 0,
                until: 0,
            });
        }
    }

    /// No more aggregates on `flow`; what is held is handed out.
    pub fn close(&mut self, flow: u8, out: &mut impl FnMut(T, Fate)) {
        self.release(usize::from(flow), u16::MAX, out);
        if let Some(order) = self.orders.get_mut(usize::from(flow)) {
            *order = None;
        }
    }

    /// Takes a frame. `out` is called for every item that is done, in the order of delivery.
    pub fn accept(&mut self, arrival: Arrival, item: T, now: u64, out: &mut impl FnMut(T, Fate)) {
        let flow = usize::from(arrival.flow).min(FLOWS - 1);
        if arrival.group || self.orders.get(flow).is_none_or(Option::is_none) {
            if !arrival.group {
                let number = (arrival.sequence, arrival.fragment);
                let last = self.last.get_mut(flow).and_then(|last| last.replace(number));
                if arrival.retry && last == Some(number) {
                    return out(item, Fate::Drop(Drop::Duplicate));
                }
            }
            let fate = check(&mut self.packets, &arrival);
            return out(item, fate);
        }
        let Some(Some(order)) = self.orders.get_mut(flow) else { return };
        if arrival.fragment != 0 || arrival.more {
            return out(item, Fate::Drop(Drop::Fragment));
        }
        let ahead = arrival.sequence.wrapping_sub(order.head) & 0xfff;
        if ahead >= 2048 {
            return out(item, Fate::Drop(Drop::Late));
        }
        if ahead >= order.size {
            // The sender moved its window: what is still missing below it never comes.
            let skip = ahead - order.size + 1;
            self.missing += skip_over(order, skip, &mut self.packets, out);
            order.head = arrival.sequence.wrapping_sub(order.size - 1) & 0xfff;
        }
        let place = usize::from(arrival.sequence % WINDOW);
        let Some(slot) = order.held.get_mut(place) else { return };
        if slot.is_some() {
            return out(item, Fate::Drop(Drop::Duplicate));
        }
        *slot = Some(Held { arrival, item });
        if order.count == 0 {
            order.until = now.saturating_add(WAIT);
        }
        order.count += 1;
        if run(order, &mut self.packets, out) {
            order.until = now.saturating_add(WAIT);
        }
    }

    /// The access point gave up what is missing before number `start` of `flow` and says so.
    pub fn advance(&mut self, flow: u8, start: u16, now: u64, out: &mut impl FnMut(T, Fate)) {
        let Some(Some(order)) = self.orders.get_mut(usize::from(flow)) else { return };
        let skip = start.wrapping_sub(order.head) & 0xfff;
        if skip >= 2048 {
            return;
        }
        self.missing += skip_over(order, skip, &mut self.packets, out);
        order.head = start & 0xfff;
        run(order, &mut self.packets, out);
        order.until = now.saturating_add(WAIT);
    }

    /// When [`Receive::tick`] is to be called: a frame is missing and others wait for it.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        let waiting = self.orders.iter().flatten().filter(|order| order.count > 0);
        waiting.map(|order| order.until).min()
    }

    /// Gives up the frames that were waited for long enough.
    pub fn tick(&mut self, now: u64, out: &mut impl FnMut(T, Fate)) {
        for order in self.orders.iter_mut().flatten() {
            if order.count == 0 || order.until > now {
                continue;
            }
            for _ in 0..WINDOW {
                if order.held.get(usize::from(order.head % WINDOW)).is_some_and(Option::is_some) {
                    break;
                }
                order.head = order.head.wrapping_add(1) & 0xfff;
                self.missing += 1;
            }
            run(order, &mut self.packets, out);
            order.until = now.saturating_add(WAIT);
        }
    }

    /// The network was left: every held item is dropped, every number forgotten.
    pub fn reset(&mut self, out: &mut impl FnMut(T, Fate)) {
        for order in self.orders.iter_mut().filter_map(Option::take) {
            for held in Vec::from(order.held).into_iter().flatten() {
                out(held.item, Fate::Drop(Drop::Reset));
            }
        }
        *self = Receive { missing: self.missing, ..Receive::new() };
    }

    /// Hands out up to `count` places of a flow, missing ones or not.
    fn release(&mut self, flow: usize, count: u16, out: &mut impl FnMut(T, Fate)) {
        if let Some(Some(order)) = self.orders.get_mut(flow) {
            for _ in 0..count.min(WINDOW) {
                step(order, &mut self.packets, out);
            }
        }
    }
}

/// Moves the head by `count` places and hands out what lies there. Returns how many were empty.
fn skip_over<T>(
    order: &mut Order<T>,
    count: u16,
    packets: &mut [Packets; 4],
    out: &mut impl FnMut(T, Fate),
) -> u64 {
    let held = order.count;
    for _ in 0..count.min(WINDOW) {
        step(order, packets, out);
    }
    u64::from(count - (held - order.count))
}

/// Moves the head by one and hands out what lies there.
fn step<T>(order: &mut Order<T>, packets: &mut [Packets; 4], out: &mut impl FnMut(T, Fate)) {
    let place = usize::from(order.head % WINDOW);
    if let Some(held) = order.held.get_mut(place).and_then(Option::take) {
        order.count -= 1;
        let fate = check(packets, &held.arrival);
        out(held.item, fate);
    }
    order.head = order.head.wrapping_add(1) & 0xfff;
}

/// Hands out from the head to the next missing frame. Returns whether there was anything.
fn run<T>(order: &mut Order<T>, packets: &mut [Packets; 4], out: &mut impl FnMut(T, Fate)) -> bool {
    let first = order.head;
    while order.held.get(usize::from(order.head % WINDOW)).is_some_and(Option::is_some) {
        step(order, packets, out);
    }
    order.head != first
}

/// The replay check. It runs in the order of delivery: a repeated frame of an aggregate carries
/// its old, lower packet number and is no replay.
fn check(packets: &mut [Packets; 4], arrival: &Arrival) -> Fate {
    let Some((packet, key)) = arrival.packet else { return Fate::Deliver };
    if arrival.group != (key != 0) {
        return Fate::Drop(Drop::WrongKey);
    }
    let last = packets
        .get_mut(usize::from(key))
        .and_then(|flows| flows.get_mut(usize::from(arrival.flow)));
    match last {
        Some(last) if packet > *last => {
            *last = packet;
            Fate::Deliver
        }
        _ => Fate::Drop(Drop::Replayed),
    }
}
