// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! In-place access to the device ring's buffers for the stack (RFC-0105 §1): the stack library
//! reads a received frame where the driver put it and writes a frame straight into a transmit
//! buffer — no copy of ours on either side (the copying [`StackSide::rx_pop`] /
//! [`StackSide::tx_send`] stay for callers that want one).
//!
//! CONTEXT: [`InPlace`] wraps a [`StackSide`] and adds the stack's second table: a buffer the
//! STACK holds. `rx_peek` takes the next frame out of `rx_done` and holds its buffer until
//! `rx_release`; `tx_reserve` takes a free buffer and holds it until `tx_submit` (or
//! `tx_unreserve`). This module hands out buffer numbers and object offsets only — the bytes
//! are the caller's to reach through its own mapping, and only while it holds the buffer.
//! OWNERS: @runtime @drivers
//! STATUS: Functional (TASK-0375 P2)
//! TEST_COVERAGE: `tests` below — the three in-place rejects by name, the round trips.
//!
//! INVARIANTS:
//! - One owner per side, now with four stack states: free list | lent to the driver (rx or tx)
//!   | held for rx | held for tx. A held buffer is neither in the free list nor lent, so a
//!   driver descriptor naming it is a bad descriptor (counted by `StackSide`, never acted on),
//!   and no other call hands it out.
//! - The stack's own calls are checked like the driver's: `rx_release` only of a buffer held for
//!   rx, `tx_submit` / `tx_unreserve` only of a buffer held for tx, a frame only inside the
//!   buffer's room. Anything else is refused (`Range`), counted ([`InPlace::refused`]), and the
//!   tables do not change.
//! - Bounded work: `rx_peek` drops at most `buf_count` bad descriptors per call.

use alloc::vec;
use alloc::vec::Vec;

use nexus_abi::SharedMem;

use super::{layout, peek, Descriptor, Hold, StackSide, BUF_BYTES, FLAG_ERROR};
use crate::shared_ring::RingError;

/// A received frame the stack holds: its buffer, the object offset of its first byte, its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RxFrame {
    /// The buffer to give back with [`InPlace::rx_release`].
    pub buffer: u16,
    /// Object offset of the frame's first byte.
    pub at: usize,
    /// The frame's bytes (at least an Ethernet header, inside the buffer).
    pub len: usize,
}

/// A transmit buffer the stack holds: write the frame at `at` (behind the head room), at most
/// `room` bytes, then [`InPlace::tx_submit`] it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxSlot {
    /// The buffer to submit.
    pub buffer: u16,
    /// Object offset where the frame starts (the buffer's start + head room).
    pub at: usize,
    /// The most bytes a frame may have here (buffer minus head and tail room).
    pub room: usize,
}

/// What the stack does with a buffer it does not lend: nothing, or hold it for one direction.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lend {
    None,
    Rx,
    Tx,
}

/// The stack's side with in-place frames: a [`StackSide`] plus the buffers the stack holds.
pub struct InPlace<M> {
    side: StackSide<M>,
    lend: Vec<Lend>,
    refused: u32,
}

impl<M: SharedMem + Clone> InPlace<M> {
    /// Takes over an attached side; nothing is held yet. `BadHeader` unless the buffers sit
    /// where the contract's layout puts them — then every buffer lies above the canonical ring
    /// area, and a caller that lends buffer bytes as slices never covers a page-0 word.
    pub fn new(side: StackSide<M>) -> Result<Self, RingError> {
        match layout(side.geo.buf_count) {
            Some((_, buffers_at, _)) if buffers_at == side.buffers_at => {}
            _ => return Err(RingError::BadHeader),
        }
        let lend = vec![Lend::None; side.hold.len()];
        Ok(Self { side, lend, refused: 0 })
    }

    /// The copying side (geometry, link, counters).
    pub fn side(&self) -> &StackSide<M> {
        &self.side
    }

    /// The copying side for `rx_fill`, `tx_reap`, `sleep_arm` / `sleep_disarm`, `set_state`.
    /// None of them touches a held buffer: a held buffer is neither free nor lent.
    pub fn side_mut(&mut self) -> &mut StackSide<M> {
        &mut self.side
    }

    /// Object offset of buffer 0; everything below it is header and rings.
    pub fn buffers_at(&self) -> usize {
        self.side.buffers_at
    }

    /// The stack's own calls that were refused (a buffer not held, a frame outside the room).
    /// Not 0 = a bug in the stack.
    pub fn refused(&self) -> u32 {
        self.refused
    }

    /// Buffers the stack holds now (rx and tx).
    pub fn held(&self) -> usize {
        self.lend.iter().filter(|l| **l != Lend::None).count()
    }

    fn refuse(&mut self) -> RingError {
        self.refused = self.refused.saturating_add(1);
        RingError::Range
    }

    /// The next received frame; the stack holds its buffer until [`Self::rx_release`]. A buffer
    /// the driver gives back with [`FLAG_ERROR`] goes straight to the free list (counted in
    /// `errors`); a bad descriptor is counted in `bad` and dropped.
    pub fn rx_peek(&mut self) -> Result<Option<RxFrame>, RingError> {
        let side = &mut self.side;
        for _ in 0..=side.hold.len() {
            let Some(d) = peek(&mut side.rx_done)? else { break };
            // No producer of a device ring waits for space, so nobody is owed a notify here.
            side.rx_done.consume(1)?;
            let index = usize::from(d.buffer);
            let frame = d.flags == 0 && side.geo.frame_ok(&d, 0);
            let lent = side.hold.get(index) == Some(&Hold::Rx);
            let Some(lend) = self.lend.get_mut(index).filter(|_| lent) else {
                side.bad = side.bad.saturating_add(1);
                continue;
            };
            if !(frame || d.flags == FLAG_ERROR) {
                side.bad = side.bad.saturating_add(1);
                continue;
            }
            side.hold[index] = Hold::Idle;
            side.lent_rx -= 1;
            if !frame {
                side.free.push(d.buffer);
                side.errors = side.errors.saturating_add(1);
                continue;
            }
            *lend = Lend::Rx;
            let at = side.buffers_at + index * BUF_BYTES + usize::from(d.offset);
            return Ok(Some(RxFrame { buffer: d.buffer, at, len: usize::from(d.len) }));
        }
        Ok(None)
    }

    /// The stack is done with a received frame: its buffer goes to the free list. `Range`
    /// (counted, nothing changes) for a buffer the stack does not hold for rx.
    pub fn rx_release(&mut self, buffer: u16) -> Result<(), RingError> {
        match self.lend.get_mut(usize::from(buffer)) {
            Some(lend) if *lend == Lend::Rx => {
                *lend = Lend::None;
                self.side.free.push(buffer);
                Ok(())
            }
            _ => Err(self.refuse()),
        }
    }

    /// A free buffer to write a frame into; the stack holds it until [`Self::tx_submit`] or
    /// [`Self::tx_unreserve`]. `None` when no buffer is free (drop or wait for `tx_reap`).
    pub fn tx_reserve(&mut self) -> Option<TxSlot> {
        let buffer = self.side.free.pop()?;
        let index = usize::from(buffer);
        let Some(lend) = self.lend.get_mut(index) else {
            // Unreachable: the free list holds only buffers below `buf_count`.
            self.side.free.push(buffer);
            return None;
        };
        *lend = Lend::Tx;
        let head = usize::from(self.side.geo.head_room);
        let room = BUF_BYTES - usize::from(self.side.geo.tail_room) - head;
        Some(TxSlot { buffer, at: self.side.buffers_at + index * BUF_BYTES + head, room })
    }

    /// Queues the `len`-byte frame written at the slot's `at` to the driver. `Ok(true)` =
    /// notify the driver. `Range` (counted, the buffer stays held) for a buffer not held for tx
    /// or a frame shorter than an Ethernet header or beyond the room. `PeerIndex` = the driver
    /// broke the tx ring (it holds every buffer, so it cannot be full otherwise).
    pub fn tx_submit(&mut self, buffer: u16, len: usize) -> Result<bool, RingError> {
        let index = usize::from(buffer);
        if self.lend.get(index) != Some(&Lend::Tx) {
            return Err(self.refuse());
        }
        let head = self.side.geo.head_room;
        let d =
            u16::try_from(len).ok().map(|len| Descriptor { buffer, offset: head, len, flags: 0 });
        let Some(d) = d.filter(|d| self.side.geo.frame_ok(d, head)) else {
            return Err(self.refuse());
        };
        if self.side.tx.free()? == 0 {
            return Err(RingError::PeerIndex);
        }
        self.side.tx.slot_write(0, &d.encode())?;
        self.lend[index] = Lend::None;
        self.side.hold[index] = Hold::Tx;
        self.side.tx.publish(1)
    }

    /// Gives a reserved buffer back unsent. `Range` (counted) for a buffer not held for tx.
    pub fn tx_unreserve(&mut self, buffer: u16) -> Result<(), RingError> {
        match self.lend.get_mut(usize::from(buffer)) {
            Some(lend) if *lend == Lend::Tx => {
                *lend = Lend::None;
                self.side.free.push(buffer);
                Ok(())
            }
            _ => Err(self.refuse()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use super::super::{object_bytes, DriverSide, NetGeometry};
    use super::*;
    use crate::shared_ring::HostMem;

    type Mem = Arc<HostMem>;

    const GEO: NetGeometry = NetGeometry {
        buf_count: 16,
        head_room: 12,
        tail_room: 16,
        mtu: 1500,
        mac: [2, 0, 0, 0, 0, 9],
    };
    const ROOM: usize = BUF_BYTES - 16 - 12;

    fn pair() -> (DriverSide<Mem>, InPlace<Mem>, Mem) {
        let mem = Arc::new(HostMem::new(object_bytes(GEO.buf_count).unwrap()));
        let driver = DriverSide::create(mem.clone(), GEO).unwrap();
        (driver, InPlace::new(StackSide::attach(mem.clone()).unwrap()).unwrap(), mem)
    }

    #[test]
    fn test_reject_in_place_over_buffers_off_the_layout() {
        let mem = Arc::new(HostMem::new(object_bytes(GEO.buf_count).unwrap() + 4096));
        let mut driver = DriverSide::create(mem.clone(), GEO).unwrap();
        let moved = driver.buffers_at + 4096;
        driver.buffers_at = moved;
        mem.store32(52, moved as u32);
        // Refused at attach already (the layout check); `InPlace::new` keeps its own as defence.
        assert!(matches!(StackSide::attach(mem), Err(RingError::BadHeader)));
    }

    #[test]
    fn test_reject_attach_with_a_ring_inside_the_buffer_area() {
        let mem = Arc::new(HostMem::new(object_bytes(GEO.buf_count).unwrap()));
        let driver = DriverSide::create(mem.clone(), GEO).unwrap();
        // The first ring's offset word (after the nine static words) moved onto the buffers.
        mem.store32(36, driver.buffers_at as u32);
        assert!(matches!(StackSide::attach(mem), Err(RingError::BadHeader)));
    }

    /// The driver receives `len` bytes of `fill` into the next lent buffer at offset 20.
    fn receive(driver: &mut DriverSide<Mem>, mem: &Mem, fill: u8, len: u16) -> u16 {
        let buffer = driver.rx_take().unwrap().unwrap();
        mem.write(driver.buffer_at(buffer).unwrap() + 20, &vec![fill; usize::from(len)]);
        driver.rx_complete(buffer, Some((20, len))).unwrap();
        buffer
    }

    #[test]
    fn a_received_frame_is_held_in_place_until_released() {
        let (mut driver, mut stack, mem) = pair();
        stack.side_mut().rx_fill(4).unwrap();
        let buffer = receive(&mut driver, &mem, 0xAB, 60);
        let frame = stack.rx_peek().unwrap().unwrap();
        assert_eq!(frame, RxFrame { buffer, at: driver.buffer_at(buffer).unwrap() + 20, len: 60 });
        let mut seen = [0u8; 60];
        mem.read(frame.at, &mut seen);
        assert_eq!(seen, [0xAB; 60]);
        assert_eq!((stack.held(), stack.side().free_buffers()), (1, 12));
        // A driver that names the held buffer again is a bad descriptor, nothing else.
        driver
            .rx_done
            .slot_write(0, &Descriptor { buffer, offset: 20, len: 60, flags: 0 }.encode())
            .unwrap();
        driver.rx_done.publish(1).unwrap();
        assert_eq!(stack.rx_peek(), Ok(None));
        assert_eq!((stack.side().bad(), stack.held()), (1, 1));
        stack.rx_release(buffer).unwrap();
        assert_eq!((stack.held(), stack.side().free_buffers(), stack.refused()), (0, 13, 0));
    }

    #[test]
    fn a_reserved_buffer_carries_the_frame_written_in_place() {
        let (mut driver, mut stack, mem) = pair();
        let slot = stack.tx_reserve().unwrap();
        assert_eq!((slot.at, slot.room), (driver.buffer_at(slot.buffer).unwrap() + 12, ROOM));
        mem.write(slot.at, &[0xCD; 100]);
        assert_eq!(stack.tx_submit(slot.buffer, 100), Ok(false));
        let d = driver.tx_take().unwrap().unwrap();
        assert_eq!((d.buffer, d.offset, d.len), (slot.buffer, 12, 100));
        let mut sent = [0u8; 100];
        mem.read(driver.buffer_at(d.buffer).unwrap() + 12, &mut sent);
        assert_eq!(sent, [0xCD; 100]);
        driver.tx_complete(d.buffer, true).unwrap();
        assert_eq!(stack.side_mut().tx_reap(), Ok(1));
        let other = stack.tx_reserve().unwrap();
        stack.tx_unreserve(other.buffer).unwrap();
        assert_eq!((stack.held(), stack.side().free_buffers(), stack.refused()), (0, 16, 0));
    }

    #[test]
    fn test_reject_rx_release_of_a_buffer_not_held() {
        let (mut driver, mut stack, mem) = pair();
        stack.side_mut().rx_fill(2).unwrap();
        let held = receive(&mut driver, &mem, 1, 60);
        let frame = stack.rx_peek().unwrap().unwrap();
        let lent = driver.rx_take().unwrap().unwrap(); // lent to the driver, not held
        let reserved = stack.tx_reserve().unwrap().buffer;
        let free = stack.side().free.last().copied().unwrap();
        for buffer in [free, lent, reserved, 16, u16::MAX] {
            assert_eq!(stack.rx_release(buffer), Err(RingError::Range), "buffer {buffer}");
        }
        assert_eq!((stack.refused(), stack.held(), stack.side().free_buffers()), (5, 2, 13));
        stack.rx_release(frame.buffer).unwrap();
        assert_eq!(stack.rx_release(held), Err(RingError::Range), "released twice");
        assert_eq!((stack.refused(), stack.held(), stack.side().free_buffers()), (6, 1, 14));
    }

    #[test]
    fn test_reject_tx_submit_beyond_buffer() {
        let (mut driver, mut stack, _mem) = pair();
        let slot = stack.tx_reserve().unwrap();
        for len in [ROOM + 1, BUF_BYTES, usize::from(u16::MAX) + 1, 13, 0] {
            assert_eq!(stack.tx_submit(slot.buffer, len), Err(RingError::Range), "len {len}");
        }
        assert_eq!((stack.refused(), stack.held(), driver.tx_take()), (5, 1, Ok(None)));
        assert_eq!(stack.tx_submit(slot.buffer, ROOM), Ok(false), "the room is the bound");
        assert_eq!(driver.tx_take().unwrap().map(|d| d.len), Some(ROOM as u16));
    }

    #[test]
    fn test_reject_tx_submit_of_a_buffer_not_reserved() {
        let (mut driver, mut stack, mem) = pair();
        stack.side_mut().rx_fill(1).unwrap();
        receive(&mut driver, &mem, 2, 60);
        let held_rx = stack.rx_peek().unwrap().unwrap().buffer;
        let sent = stack.tx_reserve().unwrap().buffer;
        stack.tx_submit(sent, 60).unwrap(); // lent to the driver now
        let free = stack.side().free.last().copied().unwrap();
        for buffer in [free, sent, held_rx, 16, u16::MAX] {
            assert_eq!(stack.tx_submit(buffer, 60), Err(RingError::Range), "buffer {buffer}");
            assert_eq!(stack.tx_unreserve(buffer), Err(RingError::Range), "buffer {buffer}");
        }
        assert_eq!(stack.refused(), 10);
        // A driver that returns a reserved buffer as sent frees nothing.
        let reserved = stack.tx_reserve().unwrap().buffer;
        let d = Descriptor { buffer: reserved, ..Descriptor::default() };
        driver.tx_done.slot_write(0, &d.encode()).unwrap();
        driver.tx_done.publish(1).unwrap();
        assert_eq!(stack.side_mut().tx_reap(), Ok(0));
        assert_eq!((stack.side().bad(), stack.held()), (1, 2));
        assert_eq!(stack.tx_submit(reserved, 60), Ok(false), "still the stack's");
    }
}
